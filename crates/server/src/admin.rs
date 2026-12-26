//! Services behind the web admin and CLI. Web callers must check the
//! administrator's session and CSRF token before invoking these services.

use std::collections::HashSet;
use std::fmt;

use halo_core_vault::{fingerprint, UserPublicKeys};
use halo_server_api::{AccountSource, Role, Scope, SignOutReason};
use halo_server_auth::{
    check_password_strength, hash_token, invite_is_usable, new_token, verify_totp, AuthError,
    TokenHash, TotpSecret, INVITE_TTL_SECS,
};
use halo_server_ldap::Provisioning;
use halo_vault_log as vlog;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::backup::{self, BackupInfo};
use crate::store::recovery::{self as recovery_store, HolderState};
use crate::store::{self, Device, ServerSettings, User, VaultStats};
use crate::{AppState, StoreError};

/// The most users "Add directory user" lists.
pub const DIRECTORY_SEARCH_LIMIT: usize = 50;

/// The longest username prefix a search uses (longer ones are cut).
pub const DIRECTORY_SEARCH_PREFIX_MAX: usize = 64;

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
    #[error("make another member a Manager in Halo first, or delete the vault")]
    LastManager,
    #[error("this is the vault's only member. Delete the vault instead")]
    OnlyMember,
    #[error("that user is not a member of this vault")]
    NotAMember,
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
    #[error("only directory users can have their authenticator reset here")]
    NotDirectoryUser,
    #[error("only local accounts can use password setup links")]
    NotLocalUser,
    /// Adding or looking up a directory user failed; the text says why.
    #[error("{0}")]
    Directory(String),
    #[error("this user is an admin through the directory's admin group; remove them from that group to remove admin")]
    DirectoryAdmin,
    #[error("password hashing failed")]
    Hash,
    #[error("backup failed: {0}")]
    Backup(String),
    #[error("that user has no key pair yet; they set one up when they first sign in to Halo")]
    NoKeyPair,
    #[error("that recovery request is no longer open")]
    NoSuchRequest,
    #[error("this server has a recovery key: a Recovery admin approves requests in the Halo app")]
    RecoveryKeyExists,
    #[error("type the username exactly to confirm")]
    ConfirmUsername,
    #[error(
        "the device that asked for recovery has been signed out; ask the user to request again"
    )]
    RequesterSignedOut,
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
    /// Live vaults the user owns.
    pub owned_vaults: u32,
    /// Live vaults in which the user is the only member (deleting asks what
    /// to do with them).
    pub solo_vaults: u32,
    /// An unused, unexpired invite is outstanding.
    pub invite_pending: bool,
    /// Recovery admin flag and holder state; `None` when not flagged.
    pub recovery: Option<HolderState>,
    /// The user has an open, unexpired recovery request.
    pub recovery_requested: bool,
    /// An admin's **Reset keys…** stands (no approved request since).
    pub keys_reset: bool,
}

/// A row of the Devices page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub device: Device,
    pub username: String,
}

/// What deleting a user does with the vaults they hold alone. In vaults with
/// other members they are removed instead, as by [`remove_member`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultDisposition {
    /// Delete them.
    Delete,
    /// Keep them, unreachable until ownership can be transferred.
    Keep,
}

/// What a member's scope covers, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeView {
    All,
    None,
    /// Selected credentials: how many of them are live records of the vault.
    Selected {
        covered: usize,
    },
}

/// A member of a vault, as the vault page lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberDetail {
    pub user_id: Uuid,
    /// `None` for a member whose user was deleted.
    pub username: Option<String>,
    pub role: Role,
    pub scope: ScopeView,
    pub added_at: i64,
    /// Departed: the log still lists them but they hold no live grant (an
    /// administrator removed them, or their user was deleted); the rotation
    /// that completes it is pending.
    pub admin_removed: bool,
    /// Names of the group rules that grant this member access (empty for a
    /// manual member).
    pub via_groups: Vec<String>,
}

/// A group rule as the vault page and the Group rules page show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDetail {
    pub rule_id: Uuid,
    pub group_name: String,
    /// The group's DN, normalised.
    pub group_dn: String,
    pub role: Role,
    /// "All", "None" or "3 credentials".
    pub scope: String,
    /// A server admin deleted it; waiting for a Manager's app to sign the removal.
    pub admin_removed: bool,
    /// Enabled directory users in the group.
    pub matching_users: u32,
    /// Usernames of the members the rule grants access to (not departed).
    pub via_members: Vec<String>,
}

/// A rule with its vault, for the Group rules page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleListing {
    pub vault_id: Uuid,
    pub owner_username: Option<String>,
    pub rule: RuleDetail,
}

/// The vault page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultDetail {
    pub id: Uuid,
    pub owner_username: Option<String>,
    pub created_at: i64,
    /// When a key rotation became due, if one is pending.
    pub rotation_due: Option<i64>,
    /// Entries in the membership log.
    pub log_entries: u64,
    /// Live credential records, the denominator of a Selected scope.
    pub credentials: usize,
    pub members: Vec<MemberDetail>,
    pub rules: Vec<RuleDetail>,
    /// Whether admins can recover it.
    pub recovery: store::VaultRecovery,
    /// "No Manager can manage this vault" (spec §5.7): recovery isn't on
    /// and every Manager in the log is departed, keys-reset or waiting for a
    /// recover.
    pub no_manager: bool,
}

/// An open recovery request, as the user page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSummary {
    /// The request.
    pub id: Uuid,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub expires_at: i64,
    /// The asking device's name, if it still exists.
    pub device_name: Option<String>,
    /// The asking address.
    pub ip: Option<String>,
    /// The new keys' fingerprint.
    pub fingerprint: String,
}

/// The user page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDetail {
    pub user: User,
    /// Live vaults the user can access, with their role.
    pub vaults: Vec<(Uuid, Role)>,
    /// The key fingerprint as six groups of five digits; `None` without a key pair.
    pub fingerprint: Option<String>,
    /// Recovery admin flag and holder state; `None` when not flagged.
    pub recovery: Option<HolderState>,
    /// An admin's **Reset keys…** stands (no approved request since).
    pub keys_reset: bool,
    /// The user's open, unexpired recovery request.
    pub request: Option<RequestSummary>,
    /// The server has a recovery key (so only holders approve, in Halo).
    pub recovery_key: bool,
    /// The only confirmed holder: removing or deleting them leaves only the
    /// break-glass code (spec §3.2).
    pub last_holder: bool,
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

/// Appends `event` in the caller's transaction.
fn log(conn: &Connection, event: AuditEvent, now: i64) -> Result<(), AdminError> {
    store::audit::append(conn, &event, now)?;
    Ok(())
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
    actor: &AuditActor,
    username: &str,
    is_admin: bool,
) -> Result<(User, Link), AdminError> {
    let (username, now, url, actor) = (
        username.to_string(),
        state.now(),
        state.public_url().to_string(),
        actor.clone(),
    );
    let made = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = store::create_user(&tx, &username, is_admin, now)?;
        let link = new_invite(&tx, user.id, &url, now)?;
        let created = AuditEvent::new(actor.clone(), audit::admin::USER_CREATED)
            .target_user(user.id, user.username.clone())
            .detail("is_admin", is_admin);
        log(&tx, created, now)?;
        let invited = AuditEvent::new(actor, audit::admin::USER_INVITE_ISSUED)
            .target_user(user.id, user.username.clone());
        log(&tx, invited, now)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "user created");
        Ok((user, link))
    })
    .await?;
    state.audit_written();
    Ok(made)
}

/// Clears the user's password and TOTP, signs out all their devices and
/// admin sessions, and replaces any invite with a fresh one. Refused for the
/// last enabled admin.
pub async fn reissue_invite(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
) -> Result<Link, AdminError> {
    let (now, url, actor) = (state.now(), state.public_url().to_string(), actor.clone());
    let link = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if user.source != AccountSource::Local {
            return Err(AdminError::NotLocalUser);
        }
        // Clearing the last enabled admin's credentials would leave no one
        // able to sign in to the admin.
        guard_last_admin(&tx, &user)?;
        store::set_credentials(&tx, user_id, None, None)?;
        store::revoke_user_devices(&tx, user_id, now)?;
        store::delete_admin_sessions_for(&tx, user_id)?;
        store::delete_invites_for(&tx, user_id)?;
        let link = new_invite(&tx, user_id, &url, now)?;
        let event = AuditEvent::new(actor, audit::admin::USER_INVITE_ISSUED)
            .target_user(user_id, user.username)
            .detail("reissued", true);
        log(&tx, event, now)?;
        tx.commit()?;
        Ok(link)
    })
    .await?;
    state.audit_written();
    state.user_signed_out(user_id, SignOutReason::Deleted);
    Ok(link)
}

/// Disables or enables an account. Disabling signs out its streams and admin
/// sessions (its tokens stop working at once); the last admin can't be disabled.
pub async fn set_disabled(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    disabled: bool,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let rules = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if disabled {
            guard_last_admin(&tx, &user)?;
        }
        store::set_disabled(&tx, user_id, disabled)?;
        if disabled {
            store::delete_admin_sessions_for(&tx, user_id)?;
        }
        // Only enabled users are offered pending grants.
        let rules = crate::rules::recompute_all(&tx, now)?;
        let name = if disabled {
            audit::admin::USER_DISABLED
        } else {
            audit::admin::USER_ENABLED
        };
        let event = AuditEvent::new(actor, name).target_user(user_id, user.username);
        log(&tx, event, now)?;
        tx.commit()?;
        Ok::<_, AdminError>(rules)
    })
    .await?;
    state.audit_written();
    rules.announce(state);
    if disabled {
        state.user_signed_out(user_id, SignOutReason::Disabled);
    }
    Ok(())
}

/// Makes or removes an admin; never removes the last one, nor an admin who
/// is one because of the directory's admin group ([`AdminError::DirectoryAdmin`]). Either way the
/// flag is now set by hand: a directory user's `admin_from_directory` is
/// cleared, so the directory's admin group no longer decides it.
pub async fn set_admin(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    is_admin: bool,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if !is_admin {
            if user.is_admin && user.admin_from_directory {
                return Err(AdminError::DirectoryAdmin);
            }
            guard_last_admin(&tx, &user)?;
            store::delete_admin_sessions_for(&tx, user_id)?;
        }
        store::set_admin(&tx, user_id, is_admin)?;
        let name = if is_admin {
            audit::admin::USER_ADMIN_GRANTED
        } else {
            audit::admin::USER_ADMIN_REVOKED
        };
        log(
            &tx,
            AuditEvent::new(actor, name).target_user(user_id, user.username),
            now,
        )?;
        tx.commit()?;
        Ok(())
    })
    .await?;
    state.audit_written();
    Ok(())
}

/// Deletes `user`'s holder row, if they have one, with
/// `recovery.holder_removed` (`state`: what they were); removing a
/// confirmed holder sets "Consider replacing the recovery key", since their
/// device may have kept the seed. Returns the state they had.
fn remove_holder(
    conn: &Connection,
    actor: &AuditActor,
    user: &User,
    now: i64,
) -> Result<Option<HolderState>, AdminError> {
    let Some(state) = recovery_store::holder_state(conn, user.id)? else {
        return Ok(None);
    };
    recovery_store::unflag_holder(conn, user.id)?;
    if state == HolderState::Confirmed {
        recovery_store::set_consider_replacing(conn, now)?;
    }
    let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_HOLDER_REMOVED)
        .target_user(user.id, user.username.clone())
        .detail("state", holder_state_name(state));
    log(conn, event, now)?;
    Ok(Some(state))
}

fn holder_state_name(state: HolderState) -> &'static str {
    match state {
        HolderState::Waiting => "waiting",
        HolderState::Confirmed => "confirmed",
    }
}

/// Makes `user` a Recovery admin (`on`) or stops them being one, in the
/// caller's transaction. Returns false when nothing changed (no events).
///
/// - On: the user needs a key pair ([`AdminError::NoKeyPair`]); they become
///   a waiting holder until a holder shares the seed with them.
///   `user.recovery_admin_granted`, plus `recovery.holder_waiting` while the
///   server has a recovery key.
/// - Off: their holder row and sealed seed are deleted.
///   `user.recovery_admin_revoked` and `recovery.holder_removed`; removing
///   a confirmed holder sets "Consider replacing the recovery key".
///
/// Whether an admin may do this to themselves is the caller's rule.
pub fn set_recovery_admin(
    conn: &Connection,
    actor: &AuditActor,
    user_id: Uuid,
    on: bool,
    now: i64,
) -> Result<bool, AdminError> {
    let user = require_user(conn, user_id)?;
    if store::is_recovery_admin(conn, user_id)? == on {
        return Ok(false);
    }
    if on {
        if store::get_key_pair(conn, user_id)?.is_none() {
            return Err(AdminError::NoKeyPair);
        }
        store::set_recovery_admin(conn, user_id, true)?;
        recovery_store::flag_holder(conn, user_id, actor.id, now)?;
        let event = AuditEvent::new(actor.clone(), audit::admin::USER_RECOVERY_ADMIN_GRANTED)
            .target_user(user_id, user.username.clone());
        log(conn, event, now)?;
        if recovery_store::current_key(conn)?.is_some() {
            let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_HOLDER_WAITING)
                .target_user(user_id, user.username.clone());
            log(conn, event, now)?;
        }
    } else {
        store::set_recovery_admin(conn, user_id, false)?;
        let event = AuditEvent::new(actor.clone(), audit::admin::USER_RECOVERY_ADMIN_REVOKED)
            .target_user(user_id, user.username.clone());
        log(conn, event, now)?;
        remove_holder(conn, actor, &user, now)?;
    }
    Ok(true)
}

/// [`set_recovery_admin`] in its own transaction; then tells the other
/// Recovery admins' streams how many holders wait.
pub async fn change_recovery_admin(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    on: bool,
) -> Result<bool, AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let (changed, notice) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let changed = set_recovery_admin(&tx, &actor, user_id, on, now)?;
        let (mut holders, waiting) = recovery_store::holders_notice(&tx)?;
        holders.retain(|h| Some(*h) != actor.id);
        tx.commit()?;
        Ok((changed, (holders, waiting)))
    })
    .await?;
    if changed {
        state.audit_written();
        state.recovery_holders_changed(&notice.0, notice.1);
    }
    Ok(changed)
}

/// **Reset keys…** (spec §5.6): clears the user's wraps, ends every device
/// and web admin session (streams get `signed_out: revoked`), and writes
/// `user.keys_reset`. Their next sign-in says `keys_reset`, and a new key
/// pair comes only through an approved recovery request.
/// [`AdminError::NoKeyPair`] without one.
pub async fn reset_keys(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
) -> Result<(), AdminError> {
    reset_keys_checked(state, actor, user_id, None).await?;
    Ok(())
}

/// Check the web form against the current name under the same write lock
/// as the reset. Directory sync can rename the account.
pub(crate) async fn reset_keys_checked(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    confirmation: Option<String>,
) -> Result<String, AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let (reset, name) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if confirmation.is_some_and(|name| name.trim() != user.username) {
            return Err(AdminError::ConfirmUsername);
        }
        let reset =
            crate::recovery::reset_keys(&tx, user_id, &actor, now)?.ok_or(AdminError::NoKeyPair)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "keys reset by an admin");
        Ok((reset, user.username))
    })
    .await?;
    state.audit_written();
    reset.announce(state);
    Ok(name)
}

/// `user_id`'s open request `request_id`, after expiring overdue ones;
/// [`AdminError::NoSuchRequest`] when it isn't open or is someone else's.
fn open_request(
    conn: &Connection,
    user_id: Uuid,
    request_id: Uuid,
    now: i64,
) -> Result<recovery_store::RequestRow, AdminError> {
    crate::recovery::sweep_expired(conn, now)?;
    recovery_store::get_request(conn, request_id)?
        .filter(|r| r.state == halo_server_api::RequestState::Open && r.user_id == user_id)
        .ok_or(AdminError::NoSuchRequest)
}

/// The web admin's **Approve** (spec §5.3), only while the server has no
/// recovery key ([`AdminError::RecoveryKeyExists`]): the same key swap as a
/// holder's approval, with no statement. Refused once the asking device was
/// signed out or the user disabled ([`AdminError::RequesterSignedOut`]).
/// `request_id` must be `user_id`'s. Returns the requester's username.
pub async fn approve_request_without_key(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    request_id: Uuid,
) -> Result<String, AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let (name, approval) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        if recovery_store::current_key(&tx)?.is_some() {
            return Err(AdminError::RecoveryKeyExists);
        }
        let request = open_request(&tx, user_id, request_id, now)?;
        if !crate::recovery::requester_live(&tx, &request)? {
            return Err(AdminError::RequesterSignedOut);
        }
        let user = require_user(&tx, request.user_id)?;
        let approval = crate::recovery::approve(&tx, &request, None, actor.id, &actor, now)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "recovery request approved by an admin");
        Ok((user.username, approval))
    })
    .await?;
    state.audit_written();
    approval.announce(state);
    Ok(name)
}

/// The web admin's **Deny**: ends an open request
/// (`recovery.request_denied`). `request_id` must be `user_id`'s. Returns
/// the requester's username.
pub async fn deny_request(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    request_id: Uuid,
) -> Result<String, AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let (name, user_id, notice) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let request = open_request(&tx, user_id, request_id, now)?;
        let user = require_user(&tx, request.user_id)?;
        let notice = crate::recovery::deny(&tx, &request, actor.id, &actor, now)?;
        tx.commit()?;
        Ok((user.username, user.id, notice))
    })
    .await?;
    state.audit_written();
    state.recovery_request_decided(user_id, halo_server_api::RequestState::Denied);
    notice.announce(state);
    Ok(name)
}

/// The server's recovery key as the web admin's Recovery page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryKeySummary {
    /// The recovery fingerprint, six groups of five digits.
    pub fingerprint: String,
    /// Who set it up (or replaced the previous one); `None` once deleted.
    pub created_by: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
}

/// What the Recovery page shows (spec §7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryStatus {
    /// `None` until a Recovery admin sets the key up.
    pub key: Option<RecoveryKeySummary>,
    /// Every Recovery admin, by username.
    pub holders: Vec<recovery_store::HolderRow>,
    /// A confirmed holder was removed since the key was last replaced.
    pub consider_replacing: bool,
    /// Vaults whose escrow is sealed to an earlier key.
    pub previous_key_vaults: u32,
}

/// The server's recovery key, its holders, and what needs attention.
pub async fn recovery_status(state: &AppState) -> Result<RecoveryStatus, AdminError> {
    db(state, |conn| {
        let key = recovery_store::current_key(conn)?;
        let previous_key_vaults = match &key {
            Some(key) => recovery_store::vaults_on_previous_key(conn, key.id)?,
            None => 0,
        };
        let key = match key {
            Some(key) => Some(RecoveryKeySummary {
                fingerprint: crate::recovery::fingerprint_text(&key.public),
                created_by: store::get_user(conn, key.created_by)?.map(|u| u.username),
                created_at: key.created_at,
            }),
            None => None,
        };
        Ok(RecoveryStatus {
            key,
            holders: recovery_store::holders(conn)?,
            consider_replacing: recovery_store::consider_replacing(conn)?,
            previous_key_vaults,
        })
    })
    .await
}

/// Revokes all of the user's devices. Returns how many were live.
pub async fn sign_out_all(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
) -> Result<usize, AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let devices = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        let devices = store::revoke_user_devices(&tx, user_id, now)?;
        let event = AuditEvent::new(actor, audit::admin::USER_DEVICES_SIGNED_OUT)
            .target_user(user_id, user.username)
            .detail("devices", devices.len());
        log(&tx, event, now)?;
        tx.commit()?;
        Ok::<_, AdminError>(devices)
    })
    .await?;
    state.audit_written();
    state.user_signed_out(user_id, SignOutReason::Revoked);
    Ok(devices.len())
}

/// Forgets a directory user's authenticator and signs out their devices and
/// admin sessions; they enrol a new one at their next sign-in. Refused for a
/// local user (re-issue their invite instead).
pub async fn reset_totp(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if user.source != AccountSource::Ldap {
            return Err(AdminError::NotDirectoryUser);
        }
        store::clear_totp(&tx, user_id)?;
        store::revoke_user_devices(&tx, user_id, now)?;
        store::delete_admin_sessions_for(&tx, user_id)?;
        let event = AuditEvent::new(actor, audit::admin::USER_TOTP_RESET)
            .target_user(user_id, user.username.clone());
        log(&tx, event, now)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "directory user's authenticator reset");
        Ok(())
    })
    .await?;
    state.audit_written();
    state.user_signed_out(user_id, SignOutReason::Revoked);
    Ok(())
}

/// A directory account found by a search, for "Add directory user".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryCandidate {
    pub username: String,
    pub dn: String,
    /// Disabled in the directory.
    pub disabled: bool,
    /// Already linked to a Halo user.
    pub linked: bool,
    /// A Halo user (another one) already has this username.
    pub name_taken: bool,
}

/// Whether "Add directory user" is on: the directory is enabled and only
/// admin-added users may have accounts.
pub fn can_add_directory_users(state: &AppState) -> bool {
    state
        .directory()
        .is_some_and(|d| d.settings().provisioning == Provisioning::AdminAdded)
}

/// `text` with every occurrence of `secret` replaced by `***` (unchanged
/// when `secret` is empty): directory errors may echo the bind credentials.
pub(crate) fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "***")
    }
}

/// A directory failure for the admin's flash, without `bind_password`.
fn directory_error(bind_password: &str, err: impl fmt::Display) -> AdminError {
    AdminError::Directory(scrub_secret(&err.to_string(), bind_password))
}

fn directory_for_adding(state: &AppState) -> Result<halo_server_ldap::Directory, AdminError> {
    let directory = state
        .directory()
        .ok_or_else(|| AdminError::Directory("the directory is not turned on".into()))?;
    if directory.settings().provisioning != Provisioning::AdminAdded {
        return Err(AdminError::Directory(
            "directory users get accounts when they sign in; adding them is for \"Only users an admin added\"".into(),
        ));
    }
    Ok(directory)
}

/// Searches the directory for usernames starting with `prefix` (at most
/// [`DIRECTORY_SEARCH_LIMIT`]).
pub async fn search_directory_users(
    state: &AppState,
    prefix: &str,
) -> Result<Vec<DirectoryCandidate>, AdminError> {
    let directory = directory_for_adding(state)?;
    let prefix: String = prefix.chars().take(DIRECTORY_SEARCH_PREFIX_MAX).collect();
    let found = directory
        .search_users(&prefix, DIRECTORY_SEARCH_LIMIT)
        .await
        .map_err(|err| directory_error(&directory.settings().bind_password, err))?;
    db(state, move |conn| {
        let linked: HashSet<String> = store::directory_users(conn)?
            .into_iter()
            .map(|u| u.directory_id)
            .collect();
        let names: HashSet<String> = store::list_users(conn)?
            .into_iter()
            .map(|u| u.username.to_lowercase())
            .collect();
        Ok(found
            .into_iter()
            .map(|u| {
                let is_linked = linked.contains(&u.directory_id);
                DirectoryCandidate {
                    name_taken: !is_linked && names.contains(&u.username.to_lowercase()),
                    linked: is_linked,
                    username: u.username,
                    dn: u.dn,
                    disabled: u.disabled,
                }
            })
            .collect())
    })
    .await
}

/// Adds the directory user `username` as a Halo user linked by their
/// directory id, with their groups cached. Needs provisioning "Only users an
/// admin added"; refuses a username that is taken, a user outside the
/// required group and one the directory has disabled.
pub async fn add_directory_user(
    state: &AppState,
    actor: &AuditActor,
    username: &str,
) -> Result<User, AdminError> {
    let directory = directory_for_adding(state)?;
    let found = directory
        .find_by_username(username)
        .await
        .map_err(|err| directory_error(&directory.settings().bind_password, err))?
        .ok_or_else(|| AdminError::Directory("no such user in the directory".into()))?;
    if !crate::directory_check::in_required_group(&found, directory.settings()) {
        return Err(AdminError::Directory(
            "that user is not in the directory's required group".into(),
        ));
    }
    if found.disabled {
        return Err(AdminError::Directory(
            "that account is disabled in the directory".into(),
        ));
    }
    let (now, actor) = (state.now(), actor.clone());
    let user = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = store::create_directory_user(
            &tx,
            &found.username,
            &found.directory_id,
            &found.dn,
            now,
        )?;
        store::put_user_groups(&tx, user.id, &found.groups)?;
        let event = AuditEvent::new(actor, audit::admin::USER_CREATED)
            .target_user(user.id, user.username.clone())
            .detail("source", "directory");
        log(&tx, event, now)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "directory user added");
        Ok(user)
    })
    .await?;
    state.audit_written();
    Ok(user)
}

/// Removes `user_id` from the vault as an administrator: they lose access at
/// once (the grant is marked, with its sealed keys and overlays gone) and a
/// key rotation becomes due. Refused for the last Manager while other members
/// remain, and for a vault's only live member ([`AdminError::OnlyMember`]:
/// the vault is deleted instead; [`delete_user`] decides about a user's solo
/// vaults itself and never gets here for them). Returns the members who
/// remain, to be told. Run in a transaction.
fn remove_in_tx(
    conn: &Connection,
    actor: &AuditActor,
    vault_id: Uuid,
    user_id: Uuid,
    now: i64,
) -> Result<Vec<Uuid>, AdminError> {
    let live: Vec<_> = store::list_members(conn, vault_id)?
        .into_iter()
        .filter(|m| !m.admin_removed)
        .collect();
    let target = live
        .iter()
        .find(|m| m.user_id == user_id)
        .ok_or(AdminError::NotAMember)?;
    let others: Vec<_> = live.iter().filter(|m| m.user_id != user_id).collect();
    if others.is_empty() {
        return Err(AdminError::OnlyMember);
    }
    if target.role == Role::Manager && !others.iter().any(|m| m.role == Role::Manager) {
        return Err(AdminError::LastManager);
    }
    store::mark_admin_removed(conn, vault_id, user_id, now)?;
    // An administrator's removal sticks while rules would bring them back.
    store::add_exclusion(conn, vault_id, user_id, now)?;
    store::delete_overlays(conn, vault_id, user_id)?;
    store::set_rotation_due(conn, vault_id, now)?;
    let name = store::get_user(conn, user_id)?
        .map(|u| u.username)
        .unwrap_or_default();
    let event = AuditEvent::new(actor.clone(), audit::admin::MEMBER_REMOVED_BY_ADMIN)
        .target_user(user_id, name)
        .vault(vault_id);
    log(conn, event, now)?;
    Ok(others.iter().map(|m| m.user_id).collect())
}

/// Removes a member from a vault (the web admin's Remove). The member's
/// streams get `vault_gone` and the others `members_changed`.
pub async fn remove_member(
    state: &AppState,
    actor: &AuditActor,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let remaining = db(state, move |conn| {
        let tx = write_tx(conn)?;
        store::get_vault(&tx, vault_id)?
            .filter(|v| v.deleted_at.is_none())
            .ok_or(AdminError::NoSuchVault)?;
        let remaining = remove_in_tx(&tx, &actor, vault_id, user_id, now)?;
        tx.commit()?;
        tracing::info!(vault = %vault_id, %user_id, "member removed by an admin");
        Ok(remaining)
    })
    .await?;
    state.audit_written();
    state.vault_gone(vault_id, &[user_id]);
    state.members_changed(vault_id, &remaining);
    Ok(())
}

/// Deletes a user (never the last admin). Refused while they are the last
/// Manager of a vault with other members. In vaults with other members they
/// are removed as by [`remove_member`]; the vaults they hold alone are
/// deleted or kept as `vaults` says.
pub async fn delete_user(
    state: &AppState,
    actor: &AuditActor,
    user_id: Uuid,
    vaults: VaultDisposition,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let (gone, removed, rules, notice) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        guard_last_admin(&tx, &user)?;
        let mut gone = Vec::new();
        let mut removed = Vec::new();
        for (vault, _) in store::vaults_for_user(&tx, user_id)? {
            let others = store::vault_members(&tx, vault.id)?
                .into_iter()
                .filter(|member| *member != user_id)
                .count();
            if others > 0 {
                let remaining = remove_in_tx(&tx, &actor, vault.id, user_id, now)?;
                removed.push((vault.id, remaining));
            } else if vaults == VaultDisposition::Delete {
                if let Some(members) = store::delete_vault(&tx, vault.id, now)? {
                    let event =
                        AuditEvent::new(actor.clone(), audit::admin::VAULT_DELETED_BY_ADMIN)
                            .target_vault(vault.id)
                            .detail("reason", "owner_deleted");
                    log(&tx, event, now)?;
                    gone.push((vault.id, members));
                }
            }
        }
        let holder = remove_holder(&tx, &actor, &user, now)?;
        store::delete_user(&tx, user_id)?;
        let rules = crate::rules::recompute_all(&tx, now)?;
        let event = AuditEvent::new(actor, audit::admin::USER_DELETED)
            .target_user(user_id, user.username.clone())
            .detail(
                "vaults",
                match vaults {
                    VaultDisposition::Delete => "delete",
                    VaultDisposition::Keep => "keep",
                },
            );
        log(&tx, event, now)?;
        let notice = match holder {
            Some(_) => Some(recovery_store::holders_notice(&tx)?),
            None => None,
        };
        tx.commit()?;
        tracing::info!(user = %user.username, ?vaults, "user deleted");
        Ok::<_, AdminError>((gone, removed, rules, notice))
    })
    .await?;
    state.audit_written();
    if let Some((holders, waiting)) = notice {
        state.recovery_holders_changed(&holders, waiting);
    }
    rules.announce(state);
    state.user_signed_out(user_id, SignOutReason::Deleted);
    for (vault, members) in gone {
        state.vault_gone(vault, &members);
    }
    for (vault, remaining) in removed {
        state.vault_gone(vault, &[user_id]);
        state.members_changed(vault, &remaining);
    }
    Ok(())
}

pub(crate) async fn username(state: &AppState, id: Uuid) -> Result<String, AdminError> {
    db(state, move |conn| Ok(require_user(conn, id)?.username)).await
}

fn summarize_user(
    conn: &Connection,
    user: User,
    now: i64,
    recovery: Option<HolderState>,
) -> Result<UserSummary, AdminError> {
    let (live_devices, owned_vaults, solo_vaults, invite_pending, recovery_requested, keys_reset): (u32, u32, u32, bool, bool, bool) = conn.query_row(
        "SELECT
            (SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND revoked_at IS NULL),
            (SELECT COUNT(*) FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL),
            (SELECT COUNT(*) FROM grants g JOIN vaults v ON v.id = g.vault_id
             WHERE g.user_id = ?1 AND g.admin_removed_at IS NULL AND v.deleted_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM grants o
                               WHERE o.vault_id = g.vault_id AND o.user_id <> g.user_id
                                 AND o.admin_removed_at IS NULL)),
            EXISTS (SELECT 1 FROM invites WHERE user_id = ?1 AND used_at IS NULL AND expires_at > ?2),
            EXISTS (SELECT 1 FROM recovery_requests
                    WHERE user_id = ?1 AND state = 'open' AND expires_at > ?2),
            EXISTS (SELECT 1 FROM user_keys WHERE user_id = ?1 AND reset_at IS NOT NULL)",
        rusqlite::params![user.id, now],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
    )?;
    Ok(UserSummary {
        user,
        live_devices,
        owned_vaults,
        solo_vaults,
        invite_pending,
        recovery,
        recovery_requested,
        keys_reset,
    })
}

/// Every user with device and vault counts, by username.
pub async fn list_users(state: &AppState) -> Result<Vec<UserSummary>, AdminError> {
    let now = state.now();
    db(state, move |conn| {
        let holders: std::collections::HashMap<_, _> = recovery_store::holders(conn)?
            .into_iter()
            .map(|h| (h.user_id, h.state))
            .collect();
        store::list_users(conn)?
            .into_iter()
            .map(|user| {
                let recovery = holders.get(&user.id).copied();
                summarize_user(conn, user, now, recovery)
            })
            .collect()
    })
    .await
}

pub(crate) async fn deletion_info(state: &AppState, id: Uuid) -> Result<(String, u32), AdminError> {
    let now = state.now();
    db(state, move |conn| {
        let summary = summarize_user(conn, require_user(conn, id)?, now, None)?;
        Ok((summary.user.username, summary.solo_vaults))
    })
    .await
}

pub(crate) async fn last_holder(state: &AppState, id: Uuid) -> Result<bool, AdminError> {
    db(state, move |conn| {
        Ok(recovery_store::confirmed_holders(conn)? == [id])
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
pub async fn revoke_device(
    state: &AppState,
    actor: &AuditActor,
    device_id: Uuid,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let changed = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let device = store::get_device(&tx, device_id)?.ok_or(AdminError::NoSuchDevice)?;
        if !store::revoke_device(&tx, device_id, now)? {
            tx.commit()?;
            return Ok(false);
        }
        // The owner is the target, so the revoke shows in their account
        // activity; the device is named in the details.
        let owner = store::get_user(&tx, device.user_id)?
            .map(|u| u.username)
            .unwrap_or_default();
        let event = AuditEvent::new(actor, audit::auth::DEVICE_REVOKED)
            .target_user(device.user_id, owner)
            .detail("by", "admin")
            .detail("device_id", device_id.to_string())
            .detail("device_name", device.name);
        log(&tx, event, now)?;
        tx.commit()?;
        Ok(true)
    })
    .await?;
    if changed {
        state.audit_written();
        state.device_signed_out(device_id, SignOutReason::Revoked);
    }
    Ok(())
}

/// Live vaults with owner, record count, size and last change.
pub async fn list_vaults(state: &AppState) -> Result<Vec<VaultStats>, AdminError> {
    db(state, |conn| Ok(store::vault_stats(conn)?)).await
}

fn scope_text(scope: &vlog::Scope) -> String {
    match scope {
        vlog::Scope::All => "All".to_string(),
        vlog::Scope::None => "None".to_string(),
        vlog::Scope::Selected(ids) if ids.len() == 1 => "1 credential".to_string(),
        vlog::Scope::Selected(ids) => format!("{} credentials", ids.len()),
    }
}

/// The vault's rules (admin-removed ones included) with their match counts
/// and the members they grant.
fn rule_details(
    conn: &Connection,
    vault_id: Uuid,
    members: &[store::MemberRow],
) -> Result<Vec<RuleDetail>, AdminError> {
    store::vault_rules(conn, vault_id)?
        .into_iter()
        .map(|rule| {
            Ok(RuleDetail {
                via_members: members
                    .iter()
                    .filter(|m| !m.admin_removed && m.via_rules.contains(&rule.rule_id))
                    .map(|m| m.username.clone())
                    .collect(),
                matching_users: if rule.admin_removed_at.is_some() {
                    0
                } else {
                    store::count_active_users_in_group(conn, &rule.group_dn)?
                },
                rule_id: rule.rule_id,
                role: store::role_from_log(rule.role),
                scope: scope_text(&rule.scope),
                admin_removed: rule.admin_removed_at.is_some(),
                group_name: rule.group_name,
                group_dn: rule.group_dn,
            })
        })
        .collect()
}

/// Every group rule of the live vaults, by vault then age.
pub async fn list_rules(state: &AppState) -> Result<Vec<RuleListing>, AdminError> {
    db(state, |conn| {
        let mut out = Vec::new();
        let owners: std::collections::HashMap<Uuid, Option<String>> = store::vault_stats(conn)?
            .into_iter()
            .map(|stats| (stats.id, stats.owner_username))
            .collect();
        let mut vaults: Vec<Uuid> = store::all_rules(conn)?
            .into_iter()
            .map(|(vault, _)| vault)
            .collect();
        vaults.dedup();
        for vault in vaults {
            // Rules of deleted vaults are not listed.
            let Some(owner) = owners.get(&vault) else {
                continue;
            };
            let members = store::list_members(conn, vault)?;
            for rule in rule_details(conn, vault, &members)? {
                out.push(RuleListing {
                    vault_id: vault,
                    owner_username: owner.clone(),
                    rule,
                });
            }
        }
        Ok(out)
    })
    .await
}

/// Whether the log has Managers and none of them can manage the vault: each
/// is departed (no live grant), had their keys reset, or waits for a
/// recover (spec §5.7).
fn no_manager_left(
    conn: &Connection,
    vault_id: Uuid,
    logged: &std::collections::BTreeMap<Uuid, vlog::Member>,
) -> Result<bool, AdminError> {
    let mut managers = 0;
    for (user, member) in logged {
        if member.role != vlog::Role::Manager {
            continue;
        }
        managers += 1;
        let usable = store::grant_for(conn, vault_id, *user)?.is_some()
            && store::keys_reset_at(conn, *user)?.is_none()
            && recovery_store::get_pending_recover(conn, vault_id, *user)?.is_none();
        if usable {
            return Ok(false);
        }
    }
    Ok(managers > 0)
}

/// One vault's members, key-rotation state and log size, for its page.
pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetail, AdminError> {
    db(state, move |conn| {
        let vault = store::get_vault(conn, vault_id)?
            .filter(|v| v.deleted_at.is_none())
            .ok_or(AdminError::NoSuchVault)?;
        let live: HashSet<Uuid> = store::live_credential_ids(conn, vault_id)?
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let covered = |ids: &[Uuid]| ids.iter().filter(|id| live.contains(id)).count();
        let rows = store::list_members(conn, vault_id)?;
        let rules = rule_details(conn, vault_id, &rows)?;
        let mut members: Vec<MemberDetail> = rows
            .into_iter()
            .map(|m| MemberDetail {
                via_groups: m
                    .via_rules
                    .iter()
                    .filter_map(|id| rules.iter().find(|r| r.rule_id == *id))
                    .map(|r| r.group_name.clone())
                    .collect(),
                scope: match &m.scope {
                    Scope::All => ScopeView::All,
                    Scope::None => ScopeView::None,
                    Scope::Selected(ids) => ScopeView::Selected {
                        covered: covered(ids),
                    },
                },
                user_id: m.user_id,
                username: Some(m.username),
                role: m.role,
                added_at: m.added_at,
                admin_removed: m.admin_removed,
            })
            .collect();
        let logged = store::replay_stored(conn, vault_id)?
            .map(|state| state.members)
            .unwrap_or_default();
        let no_manager =
            vault.recovery != store::VaultRecovery::On && no_manager_left(conn, vault_id, &logged)?;
        // Log members with no grant row: their user was deleted.
        for (user, member) in logged {
            if members.iter().any(|m| m.user_id == user) {
                continue;
            }
            members.push(MemberDetail {
                user_id: user,
                username: store::get_user(conn, user)?.map(|u| u.username),
                role: store::role_from_log(member.role),
                scope: match &member.scope {
                    vlog::Scope::All => ScopeView::All,
                    vlog::Scope::None => ScopeView::None,
                    vlog::Scope::Selected(ids) => ScopeView::Selected {
                        covered: covered(ids),
                    },
                },
                added_at: 0,
                admin_removed: true,
                via_groups: Vec::new(),
            });
        }
        Ok(VaultDetail {
            id: vault.id,
            owner_username: store::get_user(conn, vault.owner_id)?.map(|u| u.username),
            created_at: vault.created_at,
            rotation_due: vault.rotation_due,
            log_entries: store::log_len(conn, vault_id)?,
            credentials: live.len(),
            members,
            rules,
            recovery: vault.recovery,
            no_manager,
        })
    })
    .await
}

/// A user's vaults and roles and their key fingerprint, for their page.
pub async fn user_detail(state: &AppState, user_id: Uuid) -> Result<UserDetail, AdminError> {
    let now = state.now();
    db(state, move |conn| {
        let user = require_user(conn, user_id)?;
        let vaults = store::vaults_for_user(conn, user_id)?
            .into_iter()
            .map(|(vault, grant)| (vault.id, grant.role))
            .collect();
        let fingerprint = store::get_key_pair(conn, user_id)?
            .and_then(|pair| {
                UserPublicKeys::from_slices(&pair.public_x25519, &pair.public_ed25519).ok()
            })
            .map(|keys| fingerprint(&keys).display());
        let holders = recovery_store::holders(conn)?;
        let confirmed = |h: &&recovery_store::HolderRow| h.state == HolderState::Confirmed;
        let recovery = holders
            .iter()
            .find(|h| h.user_id == user_id)
            .map(|h| h.state);
        let last_holder = recovery == Some(HolderState::Confirmed)
            && holders.iter().filter(confirmed).count() == 1;
        // An open request past its time reads as gone here; the next write
        // path marks it expired.
        let request = match recovery_store::open_request_for(conn, user_id)? {
            Some(request) if request.expires_at > now => Some(RequestSummary {
                id: request.id,
                created_at: request.created_at,
                expires_at: request.expires_at,
                device_name: Some(crate::recovery::request_device_label(conn, &request)?),
                ip: request.ip,
                fingerprint: crate::recovery::fingerprint_text(&request.public),
            }),
            _ => None,
        };
        Ok(UserDetail {
            user,
            vaults,
            fingerprint,
            recovery,
            keys_reset: store::keys_reset_at(conn, user_id)?.is_some(),
            request,
            recovery_key: recovery_store::current_key(conn)?.is_some(),
            last_holder,
        })
    })
    .await
}

/// Deletes a vault (members get `vault_gone`).
pub async fn delete_vault(
    state: &AppState,
    actor: &AuditActor,
    vault_id: Uuid,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let members = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let members = store::delete_vault(&tx, vault_id, now)?.ok_or(AdminError::NoSuchVault)?;
        let event =
            AuditEvent::new(actor, audit::admin::VAULT_DELETED_BY_ADMIN).target_vault(vault_id);
        log(&tx, event, now)?;
        tx.commit()?;
        Ok(members)
    })
    .await?;
    state.audit_written();
    state.vault_gone(vault_id, &members);
    Ok(())
}

pub async fn get_settings(state: &AppState) -> Result<ServerSettings, AdminError> {
    db(state, |conn| Ok(store::get_settings(conn)?)).await
}

/// Validates and stores the session settings. New values apply to the next
/// token issued.
pub async fn set_settings(
    state: &AppState,
    actor: &AuditActor,
    settings: ServerSettings,
) -> Result<(), AdminError> {
    update_settings(state, actor, move |current| *current = settings).await
}

/// Apply only the submitted fields after acquiring the write transaction.
pub(crate) async fn update_settings(
    state: &AppState,
    actor: &AuditActor,
    edit: impl FnOnce(&mut ServerSettings) + Send + 'static,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let wrote = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let old = store::get_settings(&tx)?;
        let mut settings = old;
        edit(&mut settings);
        store::set_settings(&tx, &settings)?;
        let changes = store::settings_changes(&old, &settings);
        let wrote = !changes.is_empty();
        if wrote {
            let event =
                AuditEvent::new(actor, audit::admin::SETTINGS_CHANGED).detail("changes", changes);
            log(&tx, event, now)?;
        }
        tx.commit()?;
        Ok(wrote)
    })
    .await?;
    if wrote {
        state.audit_written();
    }
    Ok(())
}

/// Stores the validated directory settings and audits only changes.
/// The audit records a changed bind password as `"changed"`.
pub async fn put_ldap_settings(
    state: &AppState,
    actor: &AuditActor,
    settings: halo_server_ldap::LdapSettings,
) -> Result<(), AdminError> {
    let (now, actor) = (state.now(), actor.clone());
    let wrote = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let old = store::get_ldap_settings(&tx)?;
        store::put_ldap_settings(&tx, &settings)?;
        let changes = store::ldap_settings_changes(old.as_ref(), &settings);
        let wrote = !changes.is_empty();
        if wrote {
            let event =
                AuditEvent::new(actor, audit::admin::SETTINGS_CHANGED).detail("changes", changes);
            log(&tx, event, now)?;
        }
        tx.commit()?;
        Ok(wrote)
    })
    .await?;
    if wrote {
        state.audit_written();
    }
    Ok(())
}

/// While no admin exists: a fresh single-use setup link (replacing earlier
/// ones), for the log at startup. `None` once an admin exists.
pub async fn ensure_setup_link(state: &AppState) -> Result<Option<Link>, AdminError> {
    let url = state.public_url().to_string();
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        store::delete_first_admin_setup_tokens(&tx)?;
        if store::count_admins(&tx, false)? > 0 {
            tx.commit()?;
            return Ok(None);
        }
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
    actor: &AuditActor,
    public_url: &str,
    username: &str,
    now: i64,
) -> Result<Link, AdminError> {
    let tx = write_tx(conn)?;
    let user = store::find_user_by_name(&tx, username)?.ok_or(AdminError::NoSuchUser)?;
    if !user.is_admin {
        return Err(AdminError::NotAdmin(user.username));
    }
    if user.source != AccountSource::Local {
        return Err(AdminError::NotLocalUser);
    }
    let token = new_token();
    let expires_at = now + RESET_LINK_TTL_SECS;
    // Re-issuing is how a leaked link is revoked: only the newest works.
    store::delete_setup_tokens_for(&tx, user.id)?;
    store::create_setup_token(&tx, &token.hash, Some(user.id), Some(expires_at))?;
    let event = AuditEvent::new(actor.clone(), audit::server::SERVER_RESET_ADMIN)
        .target_user(user.id, user.username.clone());
    log(&tx, event, now)?;
    tx.commit()?;
    Ok(Link {
        url: setup_url(public_url, &token.token),
        expires_at: Some(expires_at),
    })
}

/// [`reset_admin_link_blocking`] on the blocking pool.
pub async fn reset_admin_link(
    state: &AppState,
    actor: &AuditActor,
    username: &str,
) -> Result<Link, AdminError> {
    let (url, username, now, actor) = (
        state.public_url().to_string(),
        username.to_string(),
        state.now(),
        actor.clone(),
    );
    let link = db(state, move |conn| {
        reset_admin_link_blocking(conn, &actor, &url, &username, now)
    })
    .await?;
    state.audit_written();
    Ok(link)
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
            if !user.is_admin || user.source != AccountSource::Local {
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

fn usable_invite_user(conn: &Connection, hash: &TokenHash, now: i64) -> Result<User, AdminError> {
    let invite = store::find_invite(conn, hash)?
        .filter(|i| invite_is_usable(i.expires_at, i.used_at, now))
        .ok_or(AdminError::InvalidLink)?;
    store::get_user(conn, invite.user_id)?
        .filter(|user| user.source == AccountSource::Local)
        .ok_or(AdminError::InvalidLink)
}

/// The user an invite link is for, if it's usable (for the invite page's GET).
pub async fn invite_target(state: &AppState, token: &str) -> Result<User, AdminError> {
    let (hash, now) = (hash_token(token), state.now());
    db(state, move |conn| usable_invite_user(conn, &hash, now)).await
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
        let user_id = usable_invite_user(&tx, &token_hash, now)?.id;
        if !store::mark_invite_used(&tx, &token_hash, now)? {
            return Err(AdminError::InvalidLink);
        }
        store::set_credentials(&tx, user_id, Some(&hash), Some(&secret))?;
        store::accept_totp_step(&tx, user_id, step)?;
        let user = require_user(&tx, user_id)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "invite completed");
        Ok(user)
    })
    .await
}

/// "Verify chain": recomputes the audit log's hash chain and records
/// `audit.verified` with the outcome (`result` = `intact`, `broken` or
/// `empty`, plus `events` or the broken `seq`). The scan holds no write
/// lock; the event is its own transaction afterwards.
pub async fn verify_audit(
    state: &AppState,
    actor: &AuditActor,
) -> Result<store::audit::Verification, AdminError> {
    use store::audit::Verification;

    let verdict = state
        .db()
        .run(|conn| -> Result<Verification, StoreError> { store::audit::verify(conn) })
        .await?;
    let event = AuditEvent::new(actor.clone(), audit::admin::AUDIT_VERIFIED);
    let event = match verdict {
        Verification::Intact { events } => {
            event.detail("result", "intact").detail("events", events)
        }
        Verification::Broken { seq } => event.detail("result", "broken").detail("seq", seq),
        Verification::Empty => event.detail("result", "empty"),
    };
    audit::record(state, event).await?;
    Ok(verdict)
}

/// "Back up now": writes a backup into `<data>/backups` and prunes to
/// `backup_keep`, like the nightly run.
pub async fn backup_now(state: &AppState, actor: &AuditActor) -> Result<BackupInfo, AdminError> {
    audit::record(
        state,
        AuditEvent::new(actor.clone(), audit::admin::BACKUP_REQUESTED),
    )
    .await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_errors_never_show_the_bind_password() {
        let err = directory_error("hunter2", "bind as cn=halo with hunter2 failed");
        assert!(
            matches!(&err, AdminError::Directory(text) if text == "bind as cn=halo with *** failed"),
            "{err:?}"
        );
        assert_eq!(scrub_secret("no secret here", ""), "no secret here");
    }
}

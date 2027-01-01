//! Signing in to a Halo server and everything the app does with that
//! account (spec 2026-11-08 §5): the key pair, password and passphrase
//! changes, signing out, the account's vaults, and the sync driver.
//!
//! One `ServerAccount` per server, owned by the registry. Its non-secret
//! record lives in `servers.json` next to `vaults.json`:
//!
//! ```text
//! { "version": 1, "accounts": [{ account_id, url, username, user_id, device_id }] }
//! ```
//!
//! `account_id` is the server's user id. The keys pinned for the account's
//! members live in `pins.json` beside it (see [`crate::server_trust`]).
//! Secrets never touch the disk here:
//! the refresh token and the private key bytes are handed to Swift for the
//! Keychain ([`ServerAccountListener::save_refresh_token`], [`KeyHandoff`])
//! and given back on launch ([`ServerAccount::resume`]).
//!
//! Like the rest of the FFI these calls block (network included): call them
//! off the main thread, and never from inside a listener callback.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use halo_core_store::VaultKeys;
use halo_core_vault::{create_user_keys, RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey};
use halo_server_api::{
    Blob, ChangePasswordRequest, DeviceInfo, EnrolTotpRequest, ErrorCode, KeyPair,
    PassphraseUpdate, RecoveryKeyUpdate, RequestState, SignInRequest, SignInResponse,
};
use halo_sync_http::{
    AccountFlags, ApiClient, ClientError, ServerSync, ServerUrl, Session, SignInAnswer,
    SyncObserver, SyncState, Timing, TokenSink, VaultEvent,
};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{HaloCore, KeyHandoff};
use crate::registry::{VaultEntry, VaultRegistry};
use crate::server_history::ActivityPage;
use crate::server_recovery::{HolderInfo, RecoveryMemory, RecoveryStatus};
use crate::server_recovery_requests::{RecoveryRequestInfo, RecoveryRequestView};
use crate::server_rotation::{Follow, TrustProblem};
use crate::server_trust::{new_server_vault, refuses_vault, Fetched, StoredTrust, TrustCache};
use crate::server_vault::{EngineHooks, ServerEngine};
use crate::KeyTrust;

/// The server-side record of `keys`' public halves, wrapped by placeholders:
/// enough for the server to accept their genesis and list them.
#[cfg(test)]
pub(crate) fn placeholder_key_pair(keys: &UserKeyPair) -> KeyPair {
    let public = keys.public();
    KeyPair {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        wrapped_by_passphrase: Blob(vec![3; 120]),
        wrapped_by_recovery: Blob(vec![4; 120]),
    }
}

const ACCOUNTS_FILE: &str = "servers.json";
const ACCOUNTS_VERSION: u32 = 1;

// --- runtime -------------------------------------------------------------------

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> Result<&'static Runtime, HaloError> {
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("halo-sync")
        .enable_all()
        .build()
        .map_err(|e| HaloError::unexpected(&format!("Couldn't start server sync: {e}")))?;
    let _ = RUNTIME.set(rt);
    RUNTIME
        .get()
        .ok_or_else(|| HaloError::unexpected("Couldn't start server sync."))
}

/// Runs `fut` to completion on the sync runtime. Refuses to run on a
/// runtime thread (a listener callback), where blocking would deadlock.
fn block_on<F: std::future::Future>(fut: F) -> Result<F::Output, HaloError> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(HaloError::unexpected(
            "Server calls can't run on Halo's sync thread. Call from a background task.",
        ));
    }
    Ok(runtime()?.block_on(fut))
}

// --- records --------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountRecord {
    account_id: String,
    url: String,
    username: String,
    user_id: Uuid,
    device_id: Uuid,
    /// Records written before directory accounts existed have none: local.
    #[serde(default)]
    source: AccountSource,
}

/// Where an account's password lives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    /// A Halo account with its own password.
    #[default]
    Local,
    /// The organisation's directory (LDAP / Active Directory) checks the
    /// password: Halo can't change it.
    Directory,
}

impl From<halo_server_api::AccountSource> for AccountSource {
    fn from(s: halo_server_api::AccountSource) -> Self {
        match s {
            halo_server_api::AccountSource::Local => AccountSource::Local,
            halo_server_api::AccountSource::Ldap => AccountSource::Directory,
        }
    }
}

/// Shown when a directory account tries to change its password, here or at
/// the server (409).
const PASSWORD_MANAGED: &str = "Your password is managed by your organisation's directory.";

#[derive(Serialize, Deserialize)]
struct AccountsFile {
    version: u32,
    accounts: Vec<AccountRecord>,
}

fn accounts_path(root: &Path) -> PathBuf {
    root.join(ACCOUNTS_FILE)
}

fn read_accounts(root: &Path) -> Result<Vec<AccountRecord>, HaloError> {
    let bytes = match fs::read(accounts_path(root)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(HaloError::io(e)),
    };
    let file: AccountsFile = serde_json::from_slice(&bytes).map_err(|_| {
        HaloError::new(
            ErrorKind::Corrupt,
            "Halo's list of servers is damaged.",
            false,
        )
    })?;
    if file.version > ACCOUNTS_VERSION {
        return Err(HaloError::new(
            ErrorKind::Corrupt,
            "Halo's list of servers is from a newer version of Halo.",
            false,
        ));
    }
    let mut ids = HashSet::new();
    let mut urls = HashSet::new();
    let mut accounts = file.accounts;
    for record in &mut accounts {
        record.url = ServerUrl::parse(&record.url)
            .map_err(|e| HaloError::invalid(&e.to_string()))?
            .to_string();
        if record.account_id != record.user_id.to_string()
            || !ids.insert(record.user_id)
            || !urls.insert(record.url.clone())
        {
            return Err(HaloError::new(
                ErrorKind::Corrupt,
                "Halo's list of servers has conflicting accounts.",
                false,
            ));
        }
    }
    Ok(accounts)
}

/// Atomic write: temp file, fsync, rename.
fn write_accounts(root: &Path, accounts: &[AccountRecord]) -> Result<(), HaloError> {
    let file = AccountsFile {
        version: ACCOUNTS_VERSION,
        accounts: accounts.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|_| HaloError::unexpected("Couldn't save the list of servers."))?;
    let tmp = root.join("servers.json.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, accounts_path(root))
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        HaloError::io(e)
    })
}

/// What Swift shows about an account. No secrets.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerAccountInfo {
    /// The server's user id; the `account_id` in `VaultKind::Server`.
    pub account_id: String,
    /// Normalized server URL, e.g. `https://halo.example.com`.
    pub url: String,
    pub host: String,
    pub username: String,
    pub device_id: String,
    /// `http://` on a local or private address: show a warning.
    pub plain_http: bool,
    /// The key pair is unlocked in memory (server vaults can be unlocked).
    pub key_pair_unlocked: bool,
    /// From the last token response: ask for the passphrase every N days.
    pub passphrase_every_days: Option<u32>,
    /// `Directory`: the password is the organisation's; `change_password`
    /// is refused, so hide it.
    pub source: AccountSource,
    /// The user may act as a Recovery admin (from the last token response).
    pub recovery_admin: bool,
    /// An administrator reset this account's keys: set up a new key pair.
    pub keys_reset: bool,
    /// The state of the user's latest recovery request, if any.
    pub recovery_request: Option<RecoveryRequestState>,
}

/// Where the user's own recovery request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecoveryRequestState {
    /// Waiting for a Recovery admin to decide.
    Open,
    /// A Recovery admin approved it: the keys were reset.
    Approved,
    /// A Recovery admin refused it.
    Denied,
    /// The user withdrew it.
    Cancelled,
    /// Nobody decided in time.
    Expired,
}

impl From<RequestState> for RecoveryRequestState {
    fn from(s: RequestState) -> Self {
        match s {
            RequestState::Open => Self::Open,
            RequestState::Approved => Self::Approved,
            RequestState::Denied => Self::Denied,
            RequestState::Cancelled => Self::Cancelled,
            RequestState::Expired => Self::Expired,
        }
    }
}

/// Sync state shown per server and per vault.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ServerStatus {
    Synced,
    Syncing,
    /// "Can't reach `host`".
    Offline {
        host: String,
    },
    /// "Sign in again". Queued edits are kept.
    SignedOut,
    /// "Can't reach the directory": the server is up but can't check the
    /// organisation's directory. The sign-in is kept; retried with backoff,
    /// and vaults keep working offline.
    DirectoryUnavailable {
        host: String,
    },
    /// "Update Halo to keep syncing".
    UpdateRequired,
    /// A local problem keeps sync from working (e.g. the Keychain refused the
    /// rotated sign-in); retried. `message` is for the user.
    Error {
        message: String,
    },
}

impl From<SyncState> for ServerStatus {
    fn from(s: SyncState) -> Self {
        match s {
            SyncState::Synced => ServerStatus::Synced,
            SyncState::Syncing => ServerStatus::Syncing,
            SyncState::Offline { host } => ServerStatus::Offline { host },
            SyncState::DirectoryUnavailable { host } => ServerStatus::DirectoryUnavailable { host },
            SyncState::SignedOut => ServerStatus::SignedOut,
            SyncState::UpdateRequired { .. } => ServerStatus::UpdateRequired,
            SyncState::Error { message } => ServerStatus::Error { message },
        }
    }
}

/// Sign-in form.
#[derive(Clone, uniffi::Record)]
pub struct ServerSignIn {
    /// As typed; `https://` is assumed. `http://` only for local and private hosts.
    pub url: String,
    pub username: String,
    pub password: String,
    pub totp: String,
    /// Shown in the web admin, e.g. "Spencer's MacBook Pro".
    pub device_name: String,
    /// e.g. "macOS" or "iOS".
    pub platform: String,
}

impl fmt::Debug for ServerSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSignIn")
            .field("url", &self.url)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// The result of signing in.
#[derive(Clone, uniffi::Record)]
pub struct ServerSignedIn {
    pub account: Arc<ServerAccount>,
    /// Store in the Keychain now; later rotations arrive through the listener.
    pub refresh_token: String,
    /// False: set up the key pair (`setup_key_pair`); true: unlock it.
    pub has_key_pair: bool,
}

impl fmt::Debug for ServerSignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSignedIn")
            .field("has_key_pair", &self.has_key_pair)
            .finish_non_exhaustive()
    }
}

/// A directory account's new authenticator secret, to show as a QR code
/// and as text. Secret: give the token back with the first code
/// (`enrol_totp_on_server`); never log or store it.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct TotpEnrolmentInfo {
    pub token: String,
    pub secret_base32: String,
    pub otpauth_uri: String,
}

impl fmt::Debug for TotpEnrolmentInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TotpEnrolmentInfo(***)")
    }
}

/// What signing in came to.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ServerSignInOutcome {
    SignedIn {
        signed_in: ServerSignedIn,
    },
    /// Ask for the authenticator code and sign in again with it.
    TotpRequired,
    /// A directory account's first sign-in: show the secret, ask for the
    /// first code, then `enrol_totp_on_server`.
    TotpEnrolment {
        info: TotpEnrolmentInfo,
    },
}

#[cfg(test)]
impl ServerSignInOutcome {
    /// The signed-in result; anything else fails the test.
    pub(crate) fn signed_in(self) -> ServerSignedIn {
        match self {
            ServerSignInOutcome::SignedIn { signed_in } => signed_in,
            other => panic!("expected SignedIn, got {other:?}"),
        }
    }
}

/// Completes an enrolment.
#[derive(Clone, uniffi::Record)]
pub struct ServerTotpEnrolment {
    /// The server, as in `ServerSignIn`.
    pub url: String,
    /// `TotpEnrolmentInfo.token`.
    pub token: String,
    /// The first code from the authenticator.
    pub totp: String,
    pub device_name: String,
    pub platform: String,
}

impl fmt::Debug for ServerTotpEnrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerTotpEnrolment")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// A first device's new key pair.
#[derive(Clone, uniffi::Record)]
pub struct KeyPairSetup {
    /// Show once (the existing Recovery Key screen); never stored by Halo.
    pub recovery_code: String,
    /// The 64 private bytes, for the Keychain (`resume` takes them back).
    pub private_key: KeyHandoff,
}

impl fmt::Debug for KeyPairSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyPairSetup(***)")
    }
}

/// One vault on the server.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerVaultInfo {
    pub vault_id: String,
    pub created_at: i64,
    /// The registry entry syncing it on this device, if any.
    pub entry_id: Option<String>,
    /// For a vault not on this device that someone shared with this user: the
    /// username of the member who added them (the signer of their newest `add`
    /// or `change` entry), else the vault's creator; the name this device pinned
    /// for them if it has one, else the server's. Display data read from the
    /// server's member list and unverified log; nothing is trusted until the
    /// vault is added, which verifies the log and pins keys. `None` for the
    /// user's own vaults, vaults already here, and when the server won't say.
    pub shared_by: Option<String>,
    /// The sharer's user id, when `shared_by` is set.
    pub shared_by_id: Option<String>,
    /// `Some(KeyChanged)` when this device pinned that person's keys and the pin shows a
    /// change: a warning is safe to show on unverified data. `None` otherwise, including
    /// for a person pinned and verified: the vault's log has not been checked yet, so no
    /// trust badge may show until it is added.
    pub shared_by_trust: Option<KeyTrust>,
}

/// An invite link's details (`GET /invite/{token}`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerInvite {
    pub username: String,
    pub server: String,
}

/// Implemented in Swift. Called on Halo's sync thread. Token writes are
/// serialized with session replacement. Don't call blocking account methods here.
#[uniffi::export(with_foreign)]
pub trait ServerAccountListener: Send + Sync {
    /// Store the rotated refresh token (replacing the old one) and return
    /// true only once it is stored. Until then the new session isn't used.
    fn save_refresh_token(&self, account_id: String, device_id: String, token: String) -> bool;
    /// `status()` or `info()` may have changed.
    fn status_changed(&self, account_id: String);
    /// `vault_status(entry_id)` may have changed.
    fn vault_status_changed(&self, entry_id: String);
    /// The vault was deleted on the server or access to it was removed:
    /// offer an export, then remove the local copy.
    fn vault_gone(&self, entry_id: String);
    /// The vault's members, roles or scopes may have changed (a member list
    /// event arrived and was verified, or a rotation ended): reload
    /// `VaultMembers.list()`.
    fn members_changed(&self, entry_id: String);
    /// A key rotation this device runs (as a Manager) staged `done` of `total`
    /// records. `total` is 0 until the records are counted; `done == total`
    /// once everything was staged, just before the commit.
    fn rotation_progress(&self, entry_id: String, done: u32, total: u32);
    /// Following the vault's member list or keys failed a check: the vault
    /// stays as it was (a re-keyed vault keeps waiting for its new keys) and
    /// the app should show the blocking notice for `problem`.
    fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem);
    /// The server refused to store a change this member made to a record
    /// (`record_id`, a node, credential or trust record id) because their
    /// role or credential scope doesn't allow it. The local copy was already
    /// put back to the server's (or dropped, when the server never had it):
    /// reload the lists and tell the person their change wasn't kept.
    fn record_forbidden(&self, entry_id: String, record_id: String);
    /// This device, as a Manager, signed the removal of members a server
    /// administrator cut off (their usernames), and the rotation that goes
    /// with it landed. The removal was signed on the server's word alone
    /// (shared-vault spec §5.4): show a notice for each, such as "bob was
    /// removed by the server administrator".
    fn members_removed_by_admin(&self, entry_id: String, usernames: Vec<String>);
    /// This device, as a Manager, signed the removal of group rules (their
    /// group names, from the verified log) that the server reported as
    /// deleted by an administrator. Called only when at least one was
    /// signed. The removal was signed on the server's word alone: that is
    /// bounded to removing rules, which can never grant anyone access.
    fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>);
    /// This device, as a Manager, is fulfilling the vault's pending group
    /// grants (directory users a rule admits): `adding` is how many are
    /// still to do, counting down to 0 when the pass is done. Show it as
    /// "Adding N people from directory groups".
    fn group_grants_progress(&self, entry_id: String, adding: u32);
    /// This device, as a Manager, could not or would not fulfil the pending
    /// grant of `username`: `reason` says why (their key changed, a rule
    /// names a credential this device can't share, the server refused). A
    /// Manager can fix the rule or the person's key and the grant is tried
    /// again. Reported once per distinct reason while it stays pending.
    fn group_grant_refused(&self, entry_id: String, username: String, reason: String);
    /// This device, as a Manager, signed the removal of members the
    /// directory cut off (their usernames: they no longer belong to any
    /// group a rule names), and the rotation that goes with it landed. Show
    /// a notice such as "dana left the groups that gave access".
    fn members_left_groups(&self, entry_id: String, usernames: Vec<String>);
    /// As a Recovery admin, `count` recovery requests wait for a decision
    /// (0 when none): show or clear the badge.
    fn recovery_requests_changed(&self, count: u32);
    /// As a Recovery admin, `count` other admins wait for the seed to be
    /// shared with them (0 when none).
    fn recovery_holders_changed(&self, count: u32);
    /// The vault has members approved for recovery whose keys a Manager's
    /// device should re-issue.
    fn pending_recovers_changed(&self, entry_id: String);
    /// The user's own recovery request reached `state`.
    fn recovery_request_changed(&self, state: RecoveryRequestState);
    /// This device turned admin recovery on for the vault by itself (it had
    /// never been switched, and the server has a recovery key): show "*vault*
    /// is now recoverable by admins" with Turn off (`set_recovery(false)`).
    /// Once per vault on this device.
    fn recovery_turned_on(&self, entry_id: String);
    /// A Manager's open found the server's recovery key changed to one this
    /// device can't confirm (no signed successor from the key it trusts):
    /// the vault stays on its old key until a Manager compares this
    /// `fingerprint` and calls `VaultMembers.trust_new_recovery_key`.
    fn recovery_key_changed(&self, entry_id: String, fingerprint: String);
    /// A recovery pass over the user's vaults finished `done` of `total`.
    fn recovery_progress(&self, done: u32, total: u32);
    /// As a Recovery admin, Halo refused to re-grant a recovered member in
    /// the vault `vault_id` (a server vault id; this device may not have the
    /// vault) and signed nothing: `message` says why (its recovery copy or
    /// member list doesn't check out). The member stays waiting.
    fn recovery_regrant_refused(&self, vault_id: String, message: String);
}

// --- errors ----------------------------------------------------------------------

/// What the app shows for a disabled account (at sign-in, or a call the
/// server refuses because of it). Still `SignedOut`: signing in is the way
/// back once an admin enables it.
const ACCOUNT_DISABLED: &str = "This account is disabled. Ask your server's admin.";

const DIRECTORY_DISABLED: &str =
    "Your organisation's directory no longer lets this account sign in. Ask your admin.";

fn enrolment_expired() -> HaloError {
    HaloError::new(
        ErrorKind::SignInFailed,
        "The authenticator setup expired. Sign in again to start over.",
        true,
    )
}

fn wrong_enrolment_code() -> HaloError {
    HaloError::new(
        ErrorKind::SignInFailed,
        "That code didn't work. Check the time on your device and try again.",
        true,
    )
}

/// Whether the server's enrolment token is still good after this failure:
/// a wrong code, or the server couldn't be reached or answered unusably.
fn enrolment_survives(e: &ClientError) -> bool {
    match e {
        ClientError::Api { error, .. } => matches!(
            error.code,
            ErrorCode::InvalidCredentials | ErrorCode::Throttled | ErrorCode::DirectoryUnavailable
        ),
        ClientError::Unreachable(_)
        | ClientError::DirectoryUnavailable
        | ClientError::Certificate(_)
        | ClientError::Protocol(_) => true,
        _ => false,
    }
}

pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
    use ErrorKind as K;
    match e {
        ClientError::SignedOut(Some(ErrorCode::UserDisabled)) => {
            HaloError::new(K::SignedOut, ACCOUNT_DISABLED, false)
        }
        ClientError::SignedOut(Some(ErrorCode::DirectoryDisabled)) => {
            HaloError::new(K::SignedOut, DIRECTORY_DISABLED, false)
        }
        ClientError::Unreachable(_) => HaloError::new(
            K::ServerUnreachable,
            format!("Can't reach {host}. Check the address and your connection."),
            true,
        ),
        ClientError::DirectoryUnavailable => HaloError::new(
            K::DirectoryUnavailable,
            format!("{host} can't reach its directory. Try again later."),
            true,
        ),
        ClientError::Certificate(_) => HaloError::new(
            K::ServerUnreachable,
            format!("{host}'s certificate isn't trusted by this device."),
            false,
        ),
        ClientError::UpdateRequired(_) => HaloError::new(
            K::UpdateRequired,
            "Update Halo to keep using this server.",
            false,
        ),
        ClientError::SignedOut(_) => {
            HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
        }
        ClientError::Persist(_) => HaloError::new(
            K::Storage,
            "Halo couldn't save the server sign-in. Try again.",
            true,
        ),
        ClientError::Protocol(_) => HaloError::new(
            K::Unexpected,
            format!("{host} sent a reply Halo doesn't understand."),
            true,
        ),
        ClientError::Api { error, .. } => match error.code {
            ErrorCode::InvalidCredentials => HaloError::new(
                K::SignInFailed,
                "The username, password or code is wrong.",
                true,
            ),
            ErrorCode::TotpLocked => HaloError::new(
                K::Throttled,
                "Too many wrong codes. Try again in 15 minutes.",
                true,
            ),
            ErrorCode::Throttled => HaloError::new(
                K::Throttled,
                match error.retry_after {
                    Some(s) => format!("Too many attempts. Try again in {s} seconds."),
                    None => "Too many attempts. Try again later.".into(),
                },
                true,
            ),
            ErrorCode::UserDisabled => HaloError::new(K::SignedOut, ACCOUNT_DISABLED, false),
            ErrorCode::DirectoryDisabled => HaloError::new(K::SignedOut, DIRECTORY_DISABLED, false),
            ErrorCode::PasswordManagedByDirectory => HaloError::not_allowed(PASSWORD_MANAGED),
            ErrorCode::EnrolmentExpired => enrolment_expired(),
            ErrorCode::DirectoryUnavailable => HaloError::new(
                K::DirectoryUnavailable,
                format!("{host} can't reach its directory. Try again later."),
                true,
            ),
            code if code.requires_sign_in() => {
                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
            }
            ErrorCode::Unauthorized => {
                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
            }
            ErrorCode::WeakPassword | ErrorCode::BadRequest => {
                HaloError::new(K::Invalid, error.message, false)
            }
            ErrorCode::NotFound | ErrorCode::InviteInvalid | ErrorCode::NotAMember => {
                HaloError::new(K::NotFound, error.message, false)
            }
            ErrorCode::Forbidden => {
                HaloError::not_allowed("Your role in this vault doesn't allow that.")
            }
            ErrorCode::LastManager => HaloError::last_manager(),
            ErrorCode::RotationRequired => HaloError::new(
                K::Invalid,
                "This vault's keys must be rotated before that change.",
                false,
            ),
            ErrorCode::LogConflict => HaloError::new(
                K::Unexpected,
                "The vault's member list changed meanwhile. Try again.",
                true,
            ),
            // The server's keys for the person differ from the ones signed.
            ErrorCode::KeyMismatch => HaloError::new(
                K::KeyChanged,
                "That person's key differs from the one the server holds. Look them up again.",
                false,
            ),
            ErrorCode::RecoveryNotSetUp => HaloError::new(
                K::RecoveryNotSetUp,
                "This server has no Recovery Key yet. A Recovery admin sets it up first.",
                false,
            ),
            ErrorCode::NotRecoveryAdmin => HaloError::new(
                K::NotRecoveryAdmin,
                "Only a Recovery admin can do that.",
                false,
            ),
            ErrorCode::RequestPending => HaloError::new(
                K::RecoveryRequestPending,
                "You already have an open recovery request.",
                false,
            ),
            ErrorCode::KeysReset => HaloError::new(
                K::KeysReset,
                "An administrator reset your keys. Set up a new key pair.",
                false,
            ),
            ErrorCode::RecoveryExists
            | ErrorCode::StatementInvalid
            | ErrorCode::NoRequest
            | ErrorCode::NoPendingRecover
            | ErrorCode::RequestExpired => HaloError::new(K::Invalid, error.message, false),
            // The server's escrow set changed meanwhile: reload and retry.
            ErrorCode::EscrowRequired | ErrorCode::EscrowInvalid => {
                HaloError::new(K::Invalid, error.message, true)
            }
            _ => HaloError::new(K::Unexpected, error.message, true),
        },
    }
}

// --- the account -------------------------------------------------------------------

/// Identity of the session and lock interval that started a recovery call.
pub(crate) struct RecoverySession {
    pub(crate) session: Arc<Session>,
    generation: u64,
    pub(crate) request_id: Option<Uuid>,
}

/// A key-pair unlock belongs to one session and one interval between locks.
#[derive(uniffi::Object)]
pub struct KeyPairUnlock {
    account: Arc<ServerAccount>,
    started: RecoverySession,
}

impl KeyPairUnlock {
    fn fetch(&self) -> Result<(KeyPair, UserPublicKeys), HaloError> {
        let result = self
            .account
            .shared
            .fetch_key_pair_for(&self.started.session);
        // A missing pair drives the setup sheet. Never forward a stale failure.
        if result.is_err() {
            drop(self.account.recovery_inner(&self.started)?);
        }
        result
    }

    fn install(&self, keys: UserKeyPair) -> Result<KeyHandoff, HaloError> {
        let handoff = {
            let mut inner = self.account.recovery_inner(&self.started)?;
            let _permit = self
                .started
                .session
                .signed_in_guard()
                .map_err(|_| HaloError::new(ErrorKind::SignedOut, "Sign in again.", false))?;
            let bytes = keys.private_bytes().to_vec();
            inner.keys = Some(keys);
            KeyHandoff { bytes }
        };
        self.account.keys_ready();
        Ok(handoff)
    }
}

#[uniffi::export]
impl KeyPairUnlock {
    /// Check again when a background result reaches the UI thread.
    pub fn is_current(&self) -> bool {
        self.account
            .recovery_inner(&self.started)
            .is_ok_and(|inner| {
                !matches!(
                    inner.sync.as_ref().and_then(ServerSync::halted),
                    Some(SyncState::SignedOut)
                ) && self.started.session.signed_in_guard().is_ok()
            })
    }

    /// Later device (or after a sign-in): fetches the key pair and opens it
    /// with the Halo passphrase. Slow. Returns the private bytes for the Keychain.
    pub fn unlock_key_pair(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let (pair, public) = self.fetch()?;
        let keys = UserKeyPair::unwrap_with_passphrase(
            pair.wrapped_by_passphrase.as_bytes(),
            &passphrase,
            &public,
        )
        .map_err(HaloError::from_vault)?;
        self.install(keys)
    }

    /// "Use Recovery Key instead". Slow.
    pub fn unlock_key_pair_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
        let code = Zeroizing::new(code);
        let recovery = RecoveryKey::parse(&code).map_err(HaloError::from_vault)?;
        drop(code);
        let (pair, public) = self.fetch()?;
        let keys = UserKeyPair::unwrap_with_recovery(
            pair.wrapped_by_recovery.as_bytes(),
            &recovery,
            &public,
        )
        .map_err(HaloError::from_vault)?;
        self.install(keys)
    }
}

struct Inner {
    record: AccountRecord,
    session: Option<Arc<Session>>,
    keys: Option<UserKeyPair>,
    sync: Option<ServerSync>,
    /// Entry ids of vaults reported gone.
    gone: Vec<String>,
    /// Vault id -> entry id of the vaults syncing, so state changes don't
    /// open every core to find their entry.
    vault_entries: HashMap<Uuid, String>,
    /// Recovery seeds in memory: a break-glass session's and a pending
    /// set-up or replacement. Cleared with the key pair.
    recovery: RecoveryMemory,
    lock_generation: u64,
}

struct PreparedSync {
    runtime: &'static Runtime,
    registry: Arc<VaultRegistry>,
}

pub(crate) struct Shared {
    registry: Weak<VaultRegistry>,
    url: ServerUrl,
    api: ApiClient,
    inner: Mutex<Inner>,
    /// Serialize installation with removal, without holding this across revocation.
    membership: Mutex<()>,
    /// Refresh tasks can outlive their driver. Serialize sink replacement with writes.
    active_sink: Mutex<Weak<Sink>>,
    listener: Mutex<Option<Arc<dyn ServerAccountListener>>>,
    timing: Timing,
    /// Rotations and rekeys in flight (see [`crate::server_rotation`]).
    follow: Follow,
}

/// A signed-in (or signed-out) account on one server. Get it from the
/// registry (`sign_in_to_server`, `server_accounts`, `server_account`).
#[derive(uniffi::Object)]
pub struct ServerAccount {
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl fmt::Debug for ServerAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerAccount")
    }
}

struct Sink {
    shared: Weak<Shared>,
    device_id: Uuid,
}

impl TokenSink for Sink {
    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        let shared = self.shared.upgrade().ok_or("the account was closed")?;
        let listener = lock(&shared.listener)
            .clone()
            .ok_or("no listener to store the token")?;
        let account = shared.account_id();
        let active = lock(&shared.active_sink);
        if !std::ptr::eq(active.as_ptr(), self) {
            return Err("the session was replaced".into());
        }
        if listener.save_refresh_token(account, self.device_id.to_string(), token.to_owned()) {
            Ok(())
        } else {
            Err("the Keychain refused the token".into())
        }
    }
}

struct Observer {
    shared: Weak<Shared>,
}

impl SyncObserver for Observer {
    fn server_state(&self, state: SyncState) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if state == SyncState::SignedOut {
            // "That server's vaults lock with Sign in again" (spec §5.3).
            for core in shared.cores() {
                core.lock();
            }
        }
        if let Some(l) = shared.listener() {
            l.status_changed(shared.account_id());
        }
    }

    fn vault_state(&self, vault: Uuid, state: SyncState) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if state == SyncState::Synced {
            // A pull finished: pending grants may have appeared with it.
            crate::server_grants::request(
                &Arc::new(ServerAccount {
                    shared: shared.clone(),
                }),
                vault,
                crate::server_grants::Trigger::Routine,
            );
        }
        if let (Some(entry), Some(l)) = (shared.entry_for_vault(vault), shared.listener()) {
            l.vault_status_changed(entry);
        }
    }

    fn vault_gone(&self, vault: Uuid) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Some(entry) = shared.entry_for_vault(vault) else {
            return;
        };
        if let Ok(registry) = shared.registry() {
            if let Ok(core) = registry.core(entry.clone()) {
                core.set_server_hook(None);
            }
        }
        lock(&shared.inner).gone.push(entry.clone());
        if let Some(l) = shared.listener() {
            l.vault_gone(entry);
        }
    }

    fn vault_event(&self, vault: Uuid, event: VaultEvent) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        crate::server_rotation::follow_in_background(
            Arc::new(ServerAccount { shared }),
            vault,
            event,
        );
    }

    fn pending_grants(&self, vault: Uuid) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        crate::server_grants::request(
            &Arc::new(ServerAccount { shared }),
            vault,
            crate::server_grants::Trigger::Event,
        );
    }

    fn recovery_requests(&self, count: u32) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if let Some(l) = shared.listener() {
            l.recovery_requests_changed(count);
        }
        // Only holders hear this: an approval may have left vaults to re-grant.
        crate::server_recovery_pass::request(&Arc::new(ServerAccount { shared }));
    }

    fn recovery_holders(&self, count: u32) {
        if let Some(l) = self.shared.upgrade().and_then(|s| s.listener()) {
            l.recovery_holders_changed(count);
        }
    }

    fn pending_recovers(&self, vault: Uuid) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if let (Some(entry), Some(l)) = (shared.entry_for_vault(vault), shared.listener()) {
            l.pending_recovers_changed(entry);
        }
        // Holders hear it for recoverable vaults (Managers for the others).
        crate::server_recovery_pass::request_if_holder(&Arc::new(ServerAccount { shared }));
    }

    fn recovery_request(&self, state: RequestState) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let account = ServerAccount { shared };
        // Record it first, so `info()` agrees when the listener looks.
        crate::server_recovery_requests::decided(&account, state);
        if let Some(l) = account.listener() {
            l.recovery_request_changed(state.into());
        }
        if state != RequestState::Open {
            crate::server_recovery_requests::check_in_background(&Arc::new(account));
        }
    }

    fn stream_ready(&self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let account = Arc::new(ServerAccount { shared });
        // Events may have been missed while the stream was down.
        crate::server_recovery_pass::request_if_holder(&account);
        crate::server_recovery_requests::check_in_background(&account);
        crate::server_rotation::catch_up_in_background(account);
    }
}

impl Shared {
    fn new_sink(self: &Arc<Self>) -> Arc<Sink> {
        let sink = Arc::new(Sink {
            shared: Arc::downgrade(self),
            device_id: lock(&self.inner).record.device_id,
        });
        *lock(&self.active_sink) = Arc::downgrade(&sink);
        sink
    }

    /// The listener, cloned so no lock is held while calling it.
    fn listener(&self) -> Option<Arc<dyn ServerAccountListener>> {
        lock(&self.listener).clone()
    }

    fn account_id(&self) -> String {
        lock(&self.inner).record.account_id.clone()
    }

    fn user_id(&self) -> Uuid {
        lock(&self.inner).record.user_id
    }

    fn host(&self) -> String {
        self.url.host().to_owned()
    }

    fn registry(&self) -> Result<Arc<VaultRegistry>, HaloError> {
        self.registry
            .upgrade()
            .ok_or_else(|| HaloError::unexpected("Halo's vault list was closed."))
    }

    fn entries(&self) -> Vec<VaultEntry> {
        self.registry
            .upgrade()
            .map(|r| r.server_entries(&self.account_id()))
            .unwrap_or_default()
    }

    fn cores(&self) -> Vec<Arc<HaloCore>> {
        let Ok(registry) = self.registry() else {
            return Vec::new();
        };
        self.entries()
            .into_iter()
            .filter_map(|e| registry.core(e.id).ok())
            .collect()
    }

    fn entry_for_vault(&self, vault: Uuid) -> Option<String> {
        if let Some(id) = lock(&self.inner).vault_entries.get(&vault) {
            return Some(id.clone());
        }
        let registry = self.registry().ok()?;
        let found = self.entries().into_iter().find_map(|e| {
            let core = registry.core(e.id.clone()).ok()?;
            (core.header_vault_id() == Some(vault)).then_some(e.id)
        })?;
        lock(&self.inner).vault_entries.insert(vault, found.clone());
        Some(found)
    }

    fn session(&self) -> Result<Arc<Session>, HaloError> {
        lock(&self.inner).session.clone().ok_or_else(|| {
            HaloError::new(
                ErrorKind::SignedOut,
                format!("Sign in to {} again.", self.host()),
                false,
            )
        })
    }

    fn sync_label(&self) -> String {
        format!("{}#{}", self.url, self.account_id())
    }

    /// Starts syncing one vault: the engine in server mode, the driver
    /// worker, and the core's outbox hook.
    fn attach_sync(
        self: &Arc<Self>,
        entry_id: &str,
        core: &Arc<HaloCore>,
    ) -> Result<(), HaloError> {
        let Some(vault) = core.header_vault_id() else {
            return Ok(());
        };
        let sync = core.clone().sync();
        if !sync.is_server_mode()? {
            return Ok(());
        }
        let mut inner = lock(&self.inner);
        inner.vault_entries.insert(vault, entry_id.to_owned());
        let Some(driver) = inner.sync.as_ref() else {
            return Ok(());
        };
        let weak = Arc::downgrade(self);
        let forbidden = {
            let (weak, entry) = (weak.clone(), entry_id.to_owned());
            Arc::new(move |record: &str| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if let Some(l) = shared.listener() {
                    l.record_forbidden(entry.clone(), record.to_owned());
                }
                // The server's copy comes back with a pull from the start.
                let inner = lock(&shared.inner);
                if let Some(driver) = inner.sync.as_ref() {
                    driver.repull(vault);
                }
            })
        };
        let ignored_key = {
            let weak = weak.clone();
            Arc::new(move |key_id: u32| {
                weak.upgrade()
                    .is_some_and(|shared| shared.follow.ignores(vault, key_id))
            })
        };
        let hooks = EngineHooks {
            forbidden,
            ignored_key,
        };
        driver.add_vault(vault, Arc::new(ServerEngine::new(sync).with_hooks(hooks)));
        core.set_server_hook(Some(Arc::new(move || {
            if let Some(shared) = weak.upgrade() {
                if let Some(driver) = lock(&shared.inner).sync.as_ref() {
                    driver.local_change(vault);
                }
            }
        })));
        Ok(())
    }

    // Resolve all fallible local work before replacing a saved device or session.
    fn prepare_sync(&self, replacing_device: bool) -> Result<PreparedSync, HaloError> {
        let runtime = runtime()?;
        let registry = self.registry()?;
        let account_id = self.account_id();
        let label = self.sync_label();
        for entry in registry.vaults() {
            let repair = crate::server_move::repair_move(&registry, &entry, &account_id, &label);
            // Resume has no device to revoke. An unavailable vault must not
            // prevent the other registered vaults attaching to the driver.
            if replacing_device {
                repair?;
            }
        }
        if replacing_device {
            for entry in self.entries() {
                let core = registry.core(entry.id)?;
                if core.header_vault_id().is_some() {
                    core.sync().is_server_mode()?;
                }
            }
        }
        Ok(PreparedSync { runtime, registry })
    }

    fn start(self: &Arc<Self>, session: Arc<Session>) -> Result<(), HaloError> {
        self.install_sync(session, self.prepare_sync(false)?);
        Ok(())
    }

    fn install_sync(self: &Arc<Self>, session: Arc<Session>, prepared: PreparedSync) {
        let observer = Arc::new(Observer {
            shared: Arc::downgrade(self),
        });
        let driver = ServerSync::start(
            prepared.runtime.handle(),
            session.clone(),
            observer,
            self.timing,
        );
        {
            let mut inner = lock(&self.inner);
            inner.session = Some(session);
            inner.gone.clear();
            if let Some(old) = inner.sync.replace(driver) {
                old.stop();
            }
        }
        // Membership may change while the old device is being revoked. A later
        // registration attaches itself to the installed driver.
        let _membership = lock(&self.membership);
        for entry in self.entries() {
            if let Ok(core) = prepared.registry.core(entry.id.clone()) {
                // Already validated before committing the device. Never lose
                // its refresh token if a concurrent vault change now fails.
                let _ = self.attach_sync(&entry.id, &core);
            }
        }
    }

    /// Stops syncing one vault: its worker and the core's outbox hook. Before
    /// the vault is removed or locked for good.
    fn detach(&self, core: &Arc<HaloCore>) {
        let _membership = lock(&self.membership);
        core.set_server_hook(None);
        let Some(vault) = core.header_vault_id() else {
            return;
        };
        let mut inner = lock(&self.inner);
        inner.vault_entries.remove(&vault);
        if let Some(driver) = inner.sync.as_ref() {
            driver.remove_vault(vault);
        }
    }

    fn stop(&self) {
        *lock(&self.active_sink) = Weak::new();
        let driver = {
            let mut inner = lock(&self.inner);
            inner.session = None;
            inner.keys = None;
            inner.recovery.clear();
            inner.sync.take()
        };
        if let Some(d) = driver {
            d.stop();
        }
        for core in self.cores() {
            core.set_server_hook(None);
        }
    }

    /// `POST /auth/signout` with the current session, best effort. True when
    /// the server revoked the device (or had already).
    fn revoke_on_server(&self) -> bool {
        let Ok(session) = self.session() else {
            return false;
        };
        self.revoke_session(&session)
    }

    /// `POST /auth/signout` with `session`, best effort; true when the server
    /// revoked that device (or had already).
    fn revoke_session(&self, session: &Session) -> bool {
        let api = self.api.clone();
        let result = block_on(session.call(|access| {
            let api = api.clone();
            async move { api.sign_out(&access).await }
        }));
        // All callers retire this device, including replacement and removal.
        // A successful POST need not be followed by a stream notification.
        session.invalidate();
        matches!(result, Ok(Ok(())) | Ok(Err(ClientError::SignedOut(_))))
    }

    fn with_keys<R>(&self, f: impl FnOnce(&UserKeyPair) -> R) -> Result<R, HaloError> {
        let inner = lock(&self.inner);
        let keys = inner.keys.as_ref().ok_or_else(locked_keys)?;
        Ok(f(keys))
    }

    fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
        let bytes = self.with_keys(|k| k.private_bytes())?;
        UserKeyPair::from_private_bytes(&bytes).map_err(HaloError::from_vault)
    }

    fn set_keys(&self, keys: UserKeyPair) -> KeyHandoff {
        let handoff = KeyHandoff {
            bytes: keys.private_bytes().to_vec(),
        };
        lock(&self.inner).keys = Some(keys);
        handoff
    }

    /// Runs an authenticated call, mapping errors for Swift.
    fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
    where
        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        let session = self.session()?;
        let host = self.host();
        let api = self.api.clone();
        block_on(session.call(|access| f(api.clone(), access)))?.map_err(|e| from_client(e, &host))
    }

    fn fetch_key_pair(&self) -> Result<(KeyPair, UserPublicKeys), HaloError> {
        self.fetch_key_pair_for(self.session()?.as_ref())
    }

    fn fetch_key_pair_for(
        &self,
        session: &Session,
    ) -> Result<(KeyPair, UserPublicKeys), HaloError> {
        let pair = block_on(session.call(|access| {
            let api = self.api.clone();
            async move { api.key_pair(&access).await }
        }))?
        .map_err(|e| from_client(e, &self.host()))?
        .ok_or_else(|| {
            HaloError::new(
                ErrorKind::NoKeyPair,
                "This account has no key pair yet. Set one up.",
                false,
            )
        })?;
        let public = UserPublicKeys::from_slices(
            pair.public_x25519.as_bytes(),
            pair.public_ed25519.as_bytes(),
        )
        .map_err(HaloError::from_vault)?;
        Ok((pair, public))
    }
}

fn locked_keys() -> HaloError {
    HaloError::new(
        ErrorKind::Locked,
        "Unlock your server account with your Halo passphrase first.",
        false,
    )
}

impl ServerAccount {
    fn new(
        registry: &Arc<VaultRegistry>,
        record: AccountRecord,
        timing: Timing,
    ) -> Result<Arc<Self>, HaloError> {
        let url = ServerUrl::parse(&record.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
        Ok(Arc::new(ServerAccount {
            shared: Arc::new(Shared {
                registry: Arc::downgrade(registry),
                api: ApiClient::new(url.clone()),
                url,
                membership: Mutex::new(()),
                active_sink: Mutex::new(Weak::new()),
                inner: Mutex::new(Inner {
                    record,
                    session: None,
                    keys: None,
                    sync: None,
                    gone: Vec::new(),
                    vault_entries: HashMap::new(),
                    recovery: RecoveryMemory::default(),
                    lock_generation: 0,
                }),
                listener: Mutex::new(None),
                timing,
                follow: Follow::default(),
            }),
        }))
    }

    pub(crate) fn account_id(&self) -> String {
        self.shared.account_id()
    }

    /// Another handle on the same account, for objects that outlive a call.
    pub(crate) fn handle(&self) -> Arc<ServerAccount> {
        Arc::new(ServerAccount {
            shared: self.shared.clone(),
        })
    }

    /// Stops syncing a vault that is about to be removed or locked for good.
    pub(crate) fn detach(&self, core: &Arc<HaloCore>) {
        self.shared.detach(core);
    }

    pub(crate) fn sync_label(&self) -> String {
        self.shared.sync_label()
    }

    pub(crate) fn url(&self) -> &ServerUrl {
        &self.shared.url
    }

    pub(crate) fn user_id(&self) -> Uuid {
        self.shared.user_id()
    }

    pub(crate) fn host(&self) -> String {
        self.shared.host()
    }

    pub(crate) fn registry(&self) -> Result<Arc<VaultRegistry>, HaloError> {
        self.shared.registry()
    }

    pub(crate) fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
        self.shared.keys_copy()
    }

    pub(crate) fn attach(&self, entry_id: &str, core: &Arc<HaloCore>) -> Result<(), HaloError> {
        self.shared.attach_sync(entry_id, core)
    }

    pub(crate) fn listener(&self) -> Option<Arc<dyn ServerAccountListener>> {
        self.shared.listener()
    }

    pub(crate) fn timing(&self) -> Timing {
        self.shared.timing
    }

    /// The rotations and rekeys in flight.
    pub(crate) fn follow(&self) -> &Follow {
        &self.shared.follow
    }

    pub(crate) fn entry_for_vault(&self, vault: Uuid) -> Option<String> {
        self.shared.entry_for_vault(vault)
    }

    /// This account's vaults on this device, but those reported gone.
    pub(crate) fn live_cores(&self) -> Vec<Arc<HaloCore>> {
        let Ok(registry) = self.shared.registry() else {
            return Vec::new();
        };
        let gone = lock(&self.shared.inner).gone.clone();
        self.shared
            .entries()
            .into_iter()
            .filter(|e| !gone.contains(&e.id))
            .filter_map(|e| registry.core(e.id).ok())
            .collect()
    }

    /// True while the vault syncs through a running driver: background work
    /// for it ends when it doesn't (signed out, detached, gone).
    pub(crate) fn is_syncing(&self, vault: Uuid) -> bool {
        let inner = lock(&self.shared.inner);
        inner
            .sync
            .as_ref()
            .is_some_and(|d| d.vaults().contains(&vault))
    }

    /// Runs `f` with the sync driver, when there is one.
    pub(crate) fn with_driver<R>(&self, f: impl FnOnce(&ServerSync) -> R) -> Option<R> {
        lock(&self.shared.inner).sync.as_ref().map(f)
    }

    /// Pulls the vault now, on the calling thread (a Manager catching up
    /// before a rotation).
    pub(crate) fn pull_vault(&self, core: &Arc<HaloCore>) -> Result<(), HaloError> {
        use halo_sync_http::SyncError;
        let vault = core.header_vault_id().ok_or_else(HaloError::not_found)?;
        let session = self.shared.session()?;
        let engine = ServerEngine::new(core.clone().sync());
        match block_on(halo_sync_http::pull(&session, vault, &engine))? {
            Ok(_) => Ok(()),
            Err(SyncError::Client(e)) => Err(from_client(e, &self.host())),
            Err(SyncError::VaultGone) => Err(HaloError::not_found()),
            Err(SyncError::NewKey { .. }) => Err(HaloError::new(
                ErrorKind::Invalid,
                "The vault's keys changed meanwhile. Try again.",
                true,
            )),
            Err(SyncError::Engine(e)) => Err(HaloError::unexpected(&e.to_string())),
        }
    }

    /// The account key pair became available: vaults that couldn't follow a
    /// rekey without it try again.
    fn keys_ready(&self) {
        crate::server_rotation::resume_parked(&self.handle());
        // A holder's unlock picks up recoveries other holders left.
        crate::server_recovery_pass::request_if_holder(&self.handle());
    }

    /// Checks Keychain keys given to `resume` against `GET /me/keypair` on a
    /// thread of its own (launch needs no network): keys the server no
    /// longer holds (another device recovered the account) are forgotten
    /// and the account shows locked. Offline or signed out, they are kept.
    fn check_resumed_keys(&self, public: UserPublicKeys) {
        let account = self.handle();
        let _ = std::thread::Builder::new()
            .name("halo-key-check".to_owned())
            .spawn(move || {
                let Ok((_, server)) = account.shared.fetch_key_pair() else {
                    return;
                };
                if server == public {
                    return;
                }
                let forgotten = {
                    let mut inner = lock(&account.shared.inner);
                    let ours = inner.keys.as_ref().is_some_and(|k| k.public() == public);
                    if ours {
                        inner.keys = None;
                    }
                    ours
                };
                if forgotten {
                    if let Some(l) = account.shared.listener() {
                        l.status_changed(account.shared.account_id());
                    }
                }
            });
    }

    /// What the last token response said about the account's recovery state
    /// (updated by the stream and the recovery calls since).
    pub(crate) fn flags(&self) -> AccountFlags {
        lock(&self.shared.inner)
            .session
            .as_ref()
            .and_then(|s| s.last_flags())
            .unwrap_or_default()
    }

    /// `GET /me/keypair` and its public keys.
    pub(crate) fn fetch_key_pair(&self) -> Result<(KeyPair, UserPublicKeys), HaloError> {
        self.shared.fetch_key_pair()
    }

    pub(crate) fn recovery_session(&self) -> Result<RecoverySession, HaloError> {
        let inner = lock(&self.shared.inner);
        Ok(RecoverySession {
            session: inner
                .session
                .clone()
                .ok_or_else(|| HaloError::new(ErrorKind::SignedOut, "Sign in again.", false))?,
            generation: inner.lock_generation,
            request_id: inner.recovery.request_id,
        })
    }

    fn recovery_inner(
        &self,
        started: &RecoverySession,
    ) -> Result<MutexGuard<'_, Inner>, HaloError> {
        let inner = lock(&self.shared.inner);
        if !inner
            .session
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &started.session))
        {
            return Err(HaloError::new(
                ErrorKind::SignedOut,
                "The account session changed.",
                false,
            ));
        }
        if inner.lock_generation != started.generation {
            return Err(locked_keys());
        }
        Ok(inner)
    }

    pub(crate) fn with_current_recovery<R>(
        &self,
        started: &RecoverySession,
        f: impl FnOnce(&mut RecoveryMemory) -> R,
    ) -> Result<R, HaloError> {
        Ok(f(&mut self.recovery_inner(started)?.recovery))
    }

    /// Requester operations also have to match the request that was current
    /// before the network call. Holder operations are independent of it.
    pub(crate) fn with_current_request<R>(
        &self,
        started: &RecoverySession,
        f: impl FnOnce(&mut RecoveryMemory) -> R,
    ) -> Result<R, HaloError> {
        let mut inner = self.recovery_inner(started)?;
        if inner.recovery.request_id != started.request_id {
            return Err(HaloError::new(
                ErrorKind::RecoveryRequestPending,
                "A newer recovery request was made. Check its status again.",
                true,
            ));
        }
        Ok(f(&mut inner.recovery))
    }

    /// Only the first caller still looking at the same pending keys can
    /// install them. The Keychain handoff becomes available at the same time.
    pub(crate) fn adopt_keys(
        &self,
        started: &RecoverySession,
        expected: UserPublicKeys,
        server: UserPublicKeys,
    ) -> Result<(), HaloError> {
        {
            let mut inner = self.recovery_inner(started)?;
            if inner.recovery.requested_public() != Some(expected) {
                return Ok(());
            }
            if server != expected {
                inner.recovery.forget_requested();
                return Err(HaloError::new(
                    ErrorKind::KeyChanged,
                    "Your account's keys on the server aren't the ones you asked for. Ask for recovery again.",
                    false,
                ));
            }
            inner.keys = inner.recovery.adopt_requested()?;
            started.session.update_flags(|f| f.keys_reset = false);
        }
        self.keys_ready();
        if let Some(l) = self.shared.listener() {
            l.status_changed(self.shared.account_id());
        }
        Ok(())
    }

    /// An authenticated call; errors mapped for Swift.
    pub(crate) fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
    where
        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        self.shared.call(f)
    }

    /// The account's username.
    pub(crate) fn username(&self) -> String {
        lock(&self.shared.inner).record.username.clone()
    }

    /// This device's id on the server (signed into break-glass proofs).
    pub(crate) fn device_id(&self) -> Uuid {
        lock(&self.shared.inner).record.device_id
    }

    /// Runs `f` on the account's recovery seeds in memory.
    pub(crate) fn with_recovery<R>(&self, f: impl FnOnce(&mut RecoveryMemory) -> R) -> R {
        f(&mut lock(&self.shared.inner).recovery)
    }

    /// Like [`Self::call`], with the raw client error.
    pub(crate) fn call_raw<T, F, Fut>(&self, f: F) -> Result<Result<T, ClientError>, HaloError>
    where
        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        let session = self.shared.session()?;
        let api = self.shared.api.clone();
        block_on(session.call(|access| f(api.clone(), access)))
    }
}

#[uniffi::export]
impl ServerAccount {
    pub fn info(&self) -> ServerAccountInfo {
        let inner = lock(&self.shared.inner);
        let settings = inner.session.as_ref().and_then(|s| s.last_settings());
        let flags = inner
            .session
            .as_ref()
            .and_then(|s| s.last_flags())
            .unwrap_or_default();
        ServerAccountInfo {
            account_id: inner.record.account_id.clone(),
            url: inner.record.url.clone(),
            host: self.shared.host(),
            username: inner.record.username.clone(),
            device_id: inner.record.device_id.to_string(),
            plain_http: self.shared.url.is_plain_http(),
            key_pair_unlocked: inner.keys.is_some(),
            passphrase_every_days: settings.and_then(|s| s.passphrase_every_days),
            source: inner.record.source,
            recovery_admin: flags.recovery_admin,
            keys_reset: flags.keys_reset,
            recovery_request: flags.recovery_request.map(Into::into),
        }
    }

    /// Retains the listener. Set it before `resume`, so rotated refresh
    /// tokens can be stored. Capture the owner weakly, or clear with `None`.
    pub fn set_listener(&self, listener: Option<Arc<dyn ServerAccountListener>>) {
        *lock(&self.shared.listener) = listener;
    }

    /// On launch: the refresh token and (when unlocked with biometrics) the
    /// private key bytes from the Keychain. Starts syncing. No network call
    /// is needed; a refused session shows as `SignedOut`. An empty token (none
    /// in the Keychain) is `SignedOut` at once: show "Sign in again". The
    /// private key is used at once and checked against the server's public
    /// keys in the background: keys the server no longer holds are forgotten
    /// (`status_changed`, `key_pair_unlocked` false; unlock again).
    pub fn resume(
        &self,
        refresh_token: String,
        private_key: Option<Vec<u8>>,
    ) -> Result<(), HaloError> {
        let refresh_token = Zeroizing::new(refresh_token);
        // A finish that started before resume may still be locking its new entry.
        let registry = self.registry()?;
        let _change = registry.begin_account_change(&self.account_id())?;
        if refresh_token.trim().is_empty() && self.shared.session().is_err() {
            return Err(HaloError::new(
                ErrorKind::SignedOut,
                format!("Sign in to {} again.", self.shared.host()),
                false,
            ));
        }
        let mut resumed = None;
        if let Some(bytes) = private_key {
            let bytes = Zeroizing::new(bytes);
            let keys = UserKeyPair::from_private_bytes(&bytes)
                .map_err(|_| HaloError::invalid("A server key is 64 bytes."))?;
            resumed = Some(keys.public());
            lock(&self.shared.inner).keys = Some(keys);
            self.keys_ready();
        }
        if self.shared.session().is_err() {
            let session = Arc::new(Session::resume(
                self.shared.api.clone(),
                refresh_token.to_string(),
                self.shared.new_sink(),
            ));
            self.shared.start(session)?;
        }
        if let Some(public) = resumed {
            self.check_resumed_keys(public);
        }
        Ok(())
    }

    pub fn status(&self) -> ServerStatus {
        let inner = lock(&self.shared.inner);
        match &inner.sync {
            Some(d) => d.state().into(),
            None => ServerStatus::SignedOut,
        }
    }

    /// The vault's sync state; `None` when it isn't one of this account's
    /// syncing vaults (e.g. not created yet, or gone).
    pub fn vault_status(&self, entry_id: String) -> Option<ServerStatus> {
        let registry = self.shared.registry().ok()?;
        let vault = registry.core(entry_id).ok()?.header_vault_id()?;
        let inner = lock(&self.shared.inner);
        inner.sync.as_ref()?.vault_state(vault).map(Into::into)
    }

    /// Pull and push every vault now.
    pub fn sync_now(&self) {
        if let Some(d) = lock(&self.shared.inner).sync.as_ref() {
            d.sync_now(None);
        }
    }

    /// First device: makes the key pair, uploads both wraps, returns the
    /// Recovery Key to show and the private bytes for the Keychain. Slow.
    /// `KeyPairExists`: another device was first; use `unlock_key_pair`.
    pub fn setup_key_pair(&self, passphrase: String) -> Result<KeyPairSetup, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        if crate::server_recovery_requests::waiting(self) {
            return Err(HaloError::new(
                ErrorKind::RecoveryRequestPending,
                "You asked for recovery. Wait for a Recovery admin, or cancel the request first.",
                false,
            ));
        }
        let kdf = self.shared.registry()?.kdf();
        let new = create_user_keys(&passphrase, kdf).map_err(HaloError::from_vault)?;
        drop(passphrase);
        let public = new.keys.public();
        let pair = KeyPair {
            public_x25519: Blob(public.x25519.to_vec()),
            public_ed25519: Blob(public.ed25519.to_vec()),
            wrapped_by_passphrase: Blob(new.wrapped_by_passphrase.clone()),
            wrapped_by_recovery: Blob(new.wrapped_by_recovery.clone()),
        };
        let host = self.shared.host();
        let session = self.shared.session()?;
        let api = self.shared.api.clone();
        let put = block_on(session.call(|access| {
            let (api, pair) = (api.clone(), pair.clone());
            async move { api.put_key_pair(&access, &pair).await }
        }))?;
        match put {
            Ok(()) => {}
            Err(e) if e.status() == Some(409) && e.code() != Some(ErrorCode::KeysReset) => {
                return Err(HaloError::new(
                    ErrorKind::KeyPairExists,
                    "Another device already set up this account. Enter your Halo passphrase.",
                    false,
                ))
            }
            Err(e) => return Err(from_client(e, &host)),
        }
        if let Some(session) = lock(&self.shared.inner).session.clone() {
            session.update_flags(|f| f.keys_reset = false);
        }
        let recovery_code = new.recovery_key.display();
        let private_key = self.shared.set_keys(new.keys);
        self.keys_ready();
        Ok(KeyPairSetup {
            recovery_code,
            private_key,
        })
    }

    /// Capture the session before dispatching slow work off the UI thread.
    pub fn begin_key_pair_unlock(&self) -> Result<Arc<KeyPairUnlock>, HaloError> {
        Ok(Arc::new(KeyPairUnlock {
            account: self.handle(),
            started: self.recovery_session()?,
        }))
    }

    /// Opens the key pair with the Halo passphrase.
    pub fn unlock_key_pair(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
        self.begin_key_pair_unlock()?.unlock_key_pair(passphrase)
    }

    /// Opens the key pair with the Recovery Key.
    pub fn unlock_key_pair_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
        self.begin_key_pair_unlock()?
            .unlock_key_pair_with_recovery(code)
    }

    /// Re-wraps the private keys under a new Halo passphrase (the old one
    /// must open the server's current wrap). Slow. The private bytes, and so
    /// the Keychain item, are unchanged.
    pub fn change_passphrase(&self, old: String, new: String) -> Result<(), HaloError> {
        let (old, new) = (Zeroizing::new(old), Zeroizing::new(new));
        let kdf = self.shared.registry()?.kdf();
        let (pair, public) = self.shared.fetch_key_pair()?;
        let keys = UserKeyPair::unwrap_with_passphrase(
            pair.wrapped_by_passphrase.as_bytes(),
            &old,
            &public,
        )
        .map_err(HaloError::from_vault)?;
        let wrapped = keys
            .wrap_with_passphrase(&new, kdf)
            .map_err(HaloError::from_vault)?;
        let update = PassphraseUpdate {
            wrapped_by_passphrase: Blob(wrapped),
        };
        self.shared.call(|api, access| {
            let update = update.clone();
            async move { api.update_passphrase_wrap(&access, &update).await }
        })?;
        lock(&self.shared.inner).keys = Some(keys);
        Ok(())
    }

    /// Slow. Server Account ▸ Set New Passphrase… (after a biometric
    /// prompt, spec 2026-11-11 §5.1): re-wraps the unlocked key pair under
    /// `passphrase` (`Locked` when it isn't unlocked; `WrongVaultKey` when
    /// the server's key pair is another one now). The private bytes, and so
    /// the Keychain item, are unchanged.
    pub fn set_new_passphrase(&self, passphrase: String) -> Result<(), HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let keys = self.unlocked_and_current()?;
        let kdf = self.shared.registry()?.kdf();
        let wrapped = keys
            .wrap_with_passphrase(&passphrase, kdf)
            .map_err(HaloError::from_vault)?;
        drop(passphrase);
        let update = PassphraseUpdate {
            wrapped_by_passphrase: Blob(wrapped),
        };
        self.shared.call(|api, access| {
            let update = update.clone();
            async move { api.update_passphrase_wrap(&access, &update).await }
        })
    }

    /// Slow. Server Account ▸ New Recovery Key… (spec 2026-11-11 §5.1):
    /// re-wraps the unlocked key pair under a new Recovery Key and returns
    /// its code, to show once and have typed back; the old Recovery Key
    /// opens nothing from then on. `Locked` when the key pair isn't
    /// unlocked; `WrongVaultKey` when the server's key pair is another one.
    pub fn new_recovery_key(&self) -> Result<String, HaloError> {
        let keys = self.unlocked_and_current()?;
        let kdf = self.shared.registry()?.kdf();
        let recovery = RecoveryKey::generate();
        let wrapped = keys
            .wrap_with_recovery(&recovery, kdf)
            .map_err(HaloError::from_vault)?;
        let update = RecoveryKeyUpdate {
            wrapped_by_recovery: Blob(wrapped),
        };
        self.shared.call(|api, access| {
            let update = update.clone();
            async move { api.update_recovery_wrap(&access, &update).await }
        })?;
        Ok(recovery.display())
    }

    /// Slow. Server Account ▸ Account Activity: this account's own events
    /// on the server, newest first, a page at a time. Pass the previous
    /// page's `next` as `before` for the one after it (`None` for the first).
    pub fn account_activity(&self, before: Option<u64>) -> Result<ActivityPage, HaloError> {
        crate::server_history::activity(self, before)
    }

    /// Changes the account's password (TOTP required).
    pub fn change_password(
        &self,
        current: String,
        new: String,
        totp: String,
    ) -> Result<(), HaloError> {
        if lock(&self.shared.inner).record.source == AccountSource::Directory {
            return Err(HaloError::not_allowed(PASSWORD_MANAGED));
        }
        let request = ChangePasswordRequest { current, new, totp };
        let result = self.shared.call(|api, access| {
            let request = request.clone();
            async move { api.change_password(&access, &request).await }
        });
        let mut request = request;
        request.current.zeroize();
        request.new.zeroize();
        result
    }

    /// Signs this device out: always stops syncing, forgets the keys, locks
    /// this server's vaults and tells the listener, here and now. Local
    /// copies stay; Swift then deletes the account's Keychain items. Returns
    /// whether the server also revoked the device (false when it couldn't be
    /// reached or refused: an admin can still revoke it in the web admin).
    pub fn sign_out(&self) -> bool {
        let revoked = self.shared.revoke_on_server();
        self.shared.stop();
        for core in self.shared.cores() {
            core.lock();
        }
        if let Some(l) = self.shared.listener() {
            l.status_changed(self.shared.account_id());
        }
        revoked
    }

    /// Halo locked: forgets the unlocked key pair and any recovery seed (a
    /// break-glass session, a code not yet confirmed); their secrets are
    /// zeroized on drop. Nothing else changes. Sync keeps running and unlocked vaults stay
    /// as they are; opening a vault from its grant, creating or attaching one
    /// needs `unlock_key_pair` (or `resume` with the Keychain's private key)
    /// again, and so does following a vault's rekey or member change (it waits
    /// for the key pair). Cheap; safe anywhere.
    pub fn lock_key_pair(&self) {
        let (keys, recovery) = {
            let mut inner = lock(&self.shared.inner);
            inner.lock_generation += 1;
            (inner.keys.take(), std::mem::take(&mut inner.recovery))
        };
        drop(keys);
        drop(recovery);
        if let Some(l) = self.shared.listener() {
            l.status_changed(self.shared.account_id());
        }
    }

    /// Renames this device on the server (as shown in the web admin). Empty
    /// becomes "Unnamed device"; longer than 100 characters is cut.
    pub fn rename_device(&self, name: String) -> Result<(), HaloError> {
        self.shared.call(|api, access| {
            let name = name.clone();
            async move { api.rename_device(&access, &name).await }
        })
    }

    /// The vaults this user has on the server.
    pub fn list_vaults(&self) -> Result<Vec<ServerVaultInfo>, HaloError> {
        let list = self
            .shared
            .call(|api, access| async move { api.vaults(&access).await })?;
        let registry = self.shared.registry()?;
        let me = self.shared.user_id();
        let mut out = Vec::new();
        for v in list.vaults {
            let entry_id = registry.entry_for_vault(v.id)?.map(|e| e.id);
            let sharer = match entry_id {
                None if v.owner_id != me => self.sharer_of(v.id, v.owner_id, me),
                _ => None,
            };
            out.push(ServerVaultInfo {
                vault_id: v.id.to_string(),
                created_at: v.created_at,
                entry_id,
                shared_by: sharer.as_ref().map(|s| s.0.clone()),
                shared_by_id: sharer.as_ref().map(|s| s.1.to_string()),
                shared_by_trust: sharer.and_then(|s| s.2),
            });
        }
        Ok(out)
    }

    /// Creates a server vault named `name` and registers it, unlocked and
    /// syncing. It starts with a random credentials-all key (generation 2),
    /// which the vault's own repository uses from the start, and a signed
    /// genesis committing to both keys. When the server has a recovery key
    /// this device trusts, the vault starts recoverable by admins: a
    /// `recovery_on` with both keys escrowed follows the genesis (if that
    /// fails, the vault starts without, and is turned on at a later open).
    pub fn create_vault(&self, name: String) -> Result<VaultEntry, HaloError> {
        let (vault, user) = (Uuid::new_v4(), self.shared.user_id());
        let me = self.shared.keys_copy()?;
        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
        let mut new = new_server_vault(&me, user, vault, &vk, &cak)?;
        self.shared.call(|api, access| {
            let request = new.request.clone();
            async move { api.create_vault(&access, &request).await }
        })?;
        if let Some(entry) =
            crate::server_recovery_vault::on_at_creation(self, &me, &new.cache.log, &vk, &cak)
        {
            new.cache.log.push(entry);
        }
        let keys = self.verified_keys_of(vault, &me, &new.cache)?;
        self.register(vault, keys, &new.cache, &name, true)
    }

    /// Adds an existing server vault to this device (`list_vaults`), unlocked
    /// and syncing. Its name arrives with the first pull: call
    /// `VaultRegistry.set_cached_name` with `HaloCore.vault_name()` then.
    ///
    /// The vault's signed member list is fetched and verified, the members'
    /// keys are pinned on this device, and the keys in the grant must match
    /// the list's commitments: `KeyChanged`, `MemberLogMismatch` and
    /// `KeysMismatch` refuse it. (A slice 2 vault with no list yet gets its
    /// genesis from its owner here; anyone else is told to ask the owner.)
    pub fn attach_vault(&self, vault_id: String) -> Result<VaultEntry, HaloError> {
        let vault = Uuid::parse_str(&vault_id).map_err(|_| HaloError::not_found())?;
        let registry = self.shared.registry()?;
        if let Some(existing) = registry.entry_for_vault(vault)? {
            return Err(HaloError::invalid(&format!(
                "This vault is already on this device as \"{}\".",
                existing.name
            )));
        }
        let me = self.shared.keys_copy()?;
        let Fetched { verified, cache } =
            self.fetch_trust(vault, &StoredTrust::default(), None, &me)?;
        self.register(vault, verified.keys, &cache, "Halo", false)
    }

    /// Unlocks one of this account's vaults with the key pair. Returns the
    /// vault key, which Swift may keep like any other vault's.
    ///
    /// Online it first refreshes the vault's grant and member list (verified
    /// as for `attach_vault`, and the cache and checkpoint updated); a
    /// failed check (`KeyChanged`, `MemberLogMismatch`, `KeysMismatch`,
    /// `WrongVaultKey`) refuses the vault. When the server can't be reached,
    /// it unlocks from the cached grant and member list with the same checks.
    /// A confirmed sign-out requires signing in again. The first unlock of a slice 2 vault by its
    /// owner posts the vault's genesis. A vault that was re-keyed while it was
    /// locked opens and moves to the new keys (the returned key is the new
    /// one). A Manager's unlock starts a rotation in the background when one
    /// is due (`rotation_progress`, `MembersInfo.rotating`), and looks at the
    /// vault's admin recovery: a vault never switched is turned on when the
    /// server has a recovery key (`recovery_turned_on`, once), one on an
    /// earlier key moves to its trusted successor, and a key this device
    /// can't trust is reported (`recovery_key_changed`).
    pub fn unlock_vault(&self, entry_id: String) -> Result<KeyHandoff, HaloError> {
        let core = self.shared.registry()?.core(entry_id.clone())?;
        // Capture the lock generation before copying keys or fetching a grant.
        let mut started = core.locked_header()?;
        // A copy, so no account lock is held while the core unlocks (its
        // outbox hook takes that lock).
        let me = self.shared.keys_copy()?;
        started.session = Some(self.shared.session()?);
        let pins = self.pins()?;
        let rotated = if core.state() == crate::VaultState::Locked {
            self.refresh_locked(&core, &me, &pins)?
        } else {
            None
        };
        let vault = core.header_vault_id();
        let key_lock = vault.map(|v| self.shared.follow.key_lock(v));
        let handoff = {
            // The vault opens and moves to its newest keys with nothing else
            // storing a grant or log meanwhile.
            let _held = key_lock.as_ref().map(|l| lock(l));
            let mut handoff = core.unlock_with_grant_for(started, &me, &pins)?;
            if let Some(fetched) = rotated {
                // Re-keyed while this device had the vault locked: it opened
                // with the keys it last cached, and now moves to the new ones.
                let vk = fetched.verified.keys.vk.as_bytes().to_vec();
                core.adopt_rekey(
                    fetched.verified.keys,
                    &HashMap::new(),
                    &fetched.cache,
                    self.shared.user_id(),
                )?;
                handoff = KeyHandoff { bytes: vk };
            }
            if let Some(vault) = vault {
                // A grant that widened while the vault was locked (stored by
                // `refresh_locked` above) shows records the cursor passed.
                self.settle_coverage(&core, vault);
            }
            handoff
        };
        if let (Some(vault), Some(driver)) = (vault, lock(&self.shared.inner).sync.as_ref()) {
            driver.keys_changed(vault);
        }
        crate::server_rotation::rotate_if_due(&self.handle(), &core, &entry_id);
        crate::server_rules::sign_admin_removed_in_background(&self.handle(), &entry_id);
        crate::server_recovery_vault::check_in_background(&self.handle(), &entry_id);
        if let Some(vault) = vault {
            crate::server_grants::request(
                &self.handle(),
                vault,
                crate::server_grants::Trigger::Routine,
            );
        }
        Ok(handoff)
    }
}

/// Recovery admin flows (spec 2026-11-11 §3); the work is in
/// `server_recovery.rs`.
#[uniffi::export]
impl ServerAccount {
    /// Slow. Whether the server has a recovery key, its fingerprint, and
    /// what this account can do with it.
    pub fn recovery_status(&self) -> Result<RecoveryStatus, HaloError> {
        crate::server_recovery::status(self)
    }

    /// Slow. Starts setting up the server's recovery key: returns the
    /// break-glass code to show once. Nothing is uploaded until the code is
    /// typed back with `confirm_break_glass_code`.
    pub fn set_up_recovery(&self) -> Result<String, HaloError> {
        crate::server_recovery::set_up(self)
    }

    /// Slow. The code typed back after `set_up_recovery` or
    /// `replace_recovery_key`; when it matches, the key is uploaded.
    /// `Invalid` when it doesn't match (try again) or nothing is pending.
    pub fn confirm_break_glass_code(&self, typed: String) -> Result<(), HaloError> {
        crate::server_recovery::confirm(self, &typed)
    }

    /// Slow. Acts as a recovery key holder until Halo locks, with the
    /// break-glass code. `BreakGlassMismatch` when the code isn't for the
    /// server's recovery key.
    pub fn use_break_glass_code(&self, code: String) -> Result<(), HaloError> {
        crate::server_recovery::use_break_glass(self, &code)
    }

    /// Slow. In a break-glass session, shares the recovery key with this
    /// account, once an admin has made it a Recovery admin.
    pub fn make_me_a_holder(&self) -> Result<(), HaloError> {
        crate::server_recovery::make_me_a_holder(self)
    }

    /// Slow. Recovery admins waiting for the recovery key, with the
    /// fingerprints of their keys (holders only).
    pub fn waiting_holders(&self) -> Result<Vec<HolderInfo>, HaloError> {
        crate::server_recovery::waiting_holders(self)
    }

    /// Slow. Shares the recovery key with a waiting Recovery admin, sealed
    /// to their pinned key. `KeyChanged` when their key changed.
    pub fn share_recovery_key(&self, user_id: String) -> Result<(), HaloError> {
        crate::server_recovery::share(self, &user_id)
    }

    /// Slow. Starts replacing the recovery key (holders and break-glass
    /// sessions): returns the new break-glass code to show once; confirm it
    /// with `confirm_break_glass_code`.
    pub fn replace_recovery_key(&self) -> Result<String, HaloError> {
        crate::server_recovery::replace(self)
    }
}

/// Lost keys (spec 2026-11-11 §5.2–§5.4); the work is in
/// `server_recovery_requests.rs` and `server_recovery_pass.rs`.
#[uniffi::export]
impl ServerAccount {
    /// Slow. "I lost my passphrase and Recovery Key": makes a new key pair
    /// wrapped by `passphrase` and a new Recovery Key, and asks a Recovery
    /// admin to approve it. Returns the Recovery Key to show (the existing
    /// screens). The old key pair stays the account's until the approval;
    /// the new private bytes are handed over only after this device adopted
    /// them: on `recovery_request_changed(Approved)` (or `status_changed`
    /// with `info().key_pair_unlocked`), call `recovery_request_status` and
    /// save its `private_key` to the Keychain. `RecoveryRequestPending` when
    /// one is open already.
    pub fn request_recovery(&self, passphrase: String) -> Result<String, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        crate::server_recovery_requests::request(self, &passphrase)
    }

    /// Slow. The user's latest recovery request, with each vault as it comes
    /// back; `None` when they never asked. Once approved, it also adopts the
    /// requested key pair on this device if that hasn't happened yet
    /// (`KeyChanged` when the server holds other keys: nothing is adopted or
    /// handed out). The first call after the adoption carries the private
    /// bytes for the Keychain (`private_key`).
    pub fn recovery_request_status(&self) -> Result<Option<RecoveryRequestInfo>, HaloError> {
        crate::server_recovery_requests::status(self)
    }

    /// Slow. Withdraws the open recovery request (the passphrase turned up);
    /// the old key pair stays. `NotFound` when none is open.
    pub fn cancel_recovery_request(&self) -> Result<(), HaloError> {
        crate::server_recovery_requests::cancel(self)
    }

    /// Slow. The open recovery requests (holders and break-glass sessions).
    pub fn recovery_requests(&self) -> Result<Vec<RecoveryRequestView>, HaloError> {
        crate::server_recovery_requests::list(self)
    }

    /// Slow. Approves a request after the person was checked: signs the
    /// key reset with the recovery key, then re-grants their recoverable
    /// vaults (`recovery_progress`) and returns when that is done. When
    /// some vault was refused (its recovery copy or member list doesn't
    /// check out), the request is approved anyway and the error says so
    /// (`EscrowMismatch`, `RecoveryKeyChanged`, `MemberLogMismatch`).
    pub fn approve_recovery_request(&self, id: String) -> Result<(), HaloError> {
        crate::server_recovery_requests::approve(self, &id)
    }

    /// Slow. Denies a request; the person is told to contact their
    /// administrator.
    pub fn deny_recovery_request(&self, id: String) -> Result<(), HaloError> {
        crate::server_recovery_requests::deny(self, &id)
    }
}

impl ServerAccount {
    /// The unlocked key pair, when the server's key pair is still this one
    /// (a wrap for other keys would open nothing).
    fn unlocked_and_current(&self) -> Result<UserKeyPair, HaloError> {
        let keys = self.shared.keys_copy()?;
        let (_, public) = self.shared.fetch_key_pair()?;
        if public != keys.public() {
            return Err(HaloError::new(
                ErrorKind::WrongVaultKey,
                "This device's Halo keys are no longer your account's. Lock Halo and unlock it again.",
                false,
            ));
        }
        Ok(keys)
    }

    /// Stops syncing without telling the server (as when the app quits).
    #[cfg(test)]
    pub(crate) fn sign_out_locally_for_tests(&self) {
        self.shared.stop();
    }

    /// Stops the sync driver and its stream, keeping the session and keys:
    /// the server's events go nowhere until [`Self::restart_sync_for_tests`].
    #[cfg(test)]
    pub(crate) fn stop_sync_for_tests(&self) {
        let driver = lock(&self.shared.inner).sync.take();
        if let Some(d) = driver {
            d.stop();
        }
    }

    /// Starts the sync driver again with the same session: its stream connects anew.
    #[cfg(test)]
    pub(crate) fn restart_sync_for_tests(&self) {
        let session = self.shared.session().unwrap();
        self.shared.start(session).unwrap();
    }

    /// Sets up the key pair, or unlocks it when it exists; the private bytes (tests).
    #[cfg(test)]
    pub(crate) fn setup_key_pair_or_unlock_for_tests(&self, passphrase: &str) -> Vec<u8> {
        match self.setup_key_pair(passphrase.into()) {
            Ok(setup) => setup.private_key.bytes.clone(),
            Err(_) => self
                .unlock_key_pair(passphrase.into())
                .map(|k| k.bytes.clone())
                .unwrap_or_default(),
        }
    }

    /// The sync observer for this account (tests).
    #[cfg(test)]
    pub(crate) fn observer_for_tests(&self) -> impl SyncObserver {
        Observer {
            shared: Arc::downgrade(&self.shared),
        }
    }

    /// The vaults the driver is syncing (tests).
    #[cfg(test)]
    pub(crate) fn syncing_vaults(&self) -> Vec<Uuid> {
        lock(&self.shared.inner)
            .sync
            .as_ref()
            .map(|d| d.vaults())
            .unwrap_or_default()
    }

    /// The locked vault's refresh of its cached grant and member list before
    /// it opens. Failed checks and confirmed sign-out refuse the unlock.
    /// Offline, the cache still applies. A vault that was re-keyed since its
    /// cache was written is not cached yet. Its records, header and cache
    /// still belong together under the old keys, so it opens with them first,
    /// and the caller moves it to the returned new state
    /// ([`HaloCore::adopt_rekey`]).
    fn refresh_locked(
        &self,
        core: &Arc<HaloCore>,
        me: &UserKeyPair,
        pins: &crate::server_trust::PinStore,
    ) -> Result<Option<Fetched>, HaloError> {
        let Some(vault) = core.header_vault_id() else {
            return Ok(None);
        };
        // Fetching and storing are one step: a slower fetch can't be stored
        // over what another path stored since.
        let key_lock = self.shared.follow.key_lock(vault);
        let _held = lock(&key_lock);
        let stored = core.stored_trust()?;
        let fetched = match self.fetch_trust(vault, &stored, Some(core), me) {
            Ok(fetched) => fetched,
            Err(e) if e.kind() == ErrorKind::SignedOut || refuses_vault(&e) => return Err(e),
            // Offline and the like: the cache decides, with the same checks.
            Err(_) => return Ok(None),
        };
        if let Ok(cached) = core.verified_from_cache(me, pins) {
            if fetched.verified.state.key_id > cached.state.key_id {
                return Ok(Some(fetched));
            }
        }
        core.save_trust_cache(&fetched.cache, self.shared.user_id())?;
        Ok(None)
    }

    /// The keys a freshly built cache opens to (so creating a vault takes the
    /// same path as opening one, pins included).
    fn verified_keys_of(
        &self,
        vault: Uuid,
        me: &UserKeyPair,
        cache: &TrustCache,
    ) -> Result<VaultKeys, HaloError> {
        let pins = self.pins()?;
        let who = crate::server_trust::Who {
            vault,
            user: self.shared.user_id(),
            me,
            pins: &pins,
        };
        crate::server_trust::verify(&who, &cache.log, None, &cache.grant, &Default::default())
            .map(|v| v.keys)
    }

    /// Registers a vault, makes its core a server vault and starts syncing.
    fn register(
        &self,
        vault: Uuid,
        keys: VaultKeys,
        cache: &TrustCache,
        name: &str,
        set_name: bool,
    ) -> Result<VaultEntry, HaloError> {
        let registry = self.shared.registry()?;
        let url = self.shared.url.to_string();
        let entry = registry.add_server_entry(vault, &url, &self.account_id(), name)?;
        let result = (|| {
            let core = registry.core(entry.id.clone())?;
            core.create_server_vault(vault, keys, cache, self.shared.user_id())?;
            core.clone().sync().enable_server(&self.sync_label())?;
            if set_name {
                core.set_vault_name(entry.name.clone())?;
            }
            self.shared.attach_sync(&entry.id, &core)?;
            Ok::<_, HaloError>(core)
        })();
        match result {
            Ok(_) => Ok(entry),
            Err(e) => {
                let _ = registry.remove(entry.id, true);
                Err(e)
            }
        }
    }
}

// --- registry glue -----------------------------------------------------------------

/// The accounts the registry has opened, keyed by account id.
#[derive(Default)]
pub(crate) struct Accounts {
    map: HashMap<String, Arc<ServerAccount>>,
    changing: HashSet<String>,
    /// Enrolments `sign_in_to_server` handed out and not yet finished.
    enrolments: Vec<PendingEnrolment>,
}

/// How long the server keeps an enrolment token.
const ENROLMENT_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);
/// How many unfinished enrolments are remembered.
const ENROLMENTS_KEPT: usize = 8;

/// Who an enrolment token was issued to. Only the token's hash is kept.
struct PendingEnrolment {
    token_hash: [u8; 32],
    url: String,
    username: String,
    issued: std::time::Instant,
}

impl Drop for PendingEnrolment {
    fn drop(&mut self) {
        self.token_hash.zeroize();
        self.username.zeroize();
    }
}

fn hash_token(token: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes()).into()
}

impl Accounts {
    fn remember_enrolment(&mut self, token: &str, url: &str, username: &str) {
        self.enrolments
            .retain(|e| e.issued.elapsed() < ENROLMENT_LIFETIME);
        while self.enrolments.len() >= ENROLMENTS_KEPT {
            self.enrolments.remove(0);
        }
        self.enrolments.push(PendingEnrolment {
            token_hash: hash_token(token),
            url: url.to_owned(),
            username: username.to_owned(),
            issued: std::time::Instant::now(),
        });
    }

    /// The username the token was issued to, if this registry issued it for
    /// `url` and it's still fresh. The entry stays: a wrong code or a network
    /// failure leaves the server's token usable, so call `forget_enrolment`
    /// once the token is spent.
    fn find_enrolment(&mut self, token: &str, url: &str) -> Option<String> {
        self.enrolments
            .retain(|e| e.issued.elapsed() < ENROLMENT_LIFETIME);
        let hash = hash_token(token);
        self.enrolments
            .iter()
            .find(|e| e.token_hash == hash && e.url == url)
            .map(|e| e.username.clone())
    }

    /// Drops the remembered enrolment (spent or expired on the server).
    fn forget_enrolment(&mut self, token: &str, url: &str) {
        let hash = hash_token(token);
        self.enrolments
            .retain(|e| !(e.token_hash == hash && e.url == url));
    }
}

impl Accounts {
    pub(crate) fn get(&self, account_id: &str) -> Option<Arc<ServerAccount>> {
        self.map.get(account_id).cloned()
    }
}

/// Keep a second sign-in or removal from overtaking session replacement
/// while the previous device is revoked. No mutex spans the network call.
pub(crate) struct AccountChange<'a> {
    registry: &'a VaultRegistry,
    id: String,
}

impl Drop for AccountChange<'_> {
    fn drop(&mut self) {
        lock(self.registry.server_accounts_slot())
            .changing
            .remove(&self.id);
    }
}

impl VaultRegistry {
    pub(crate) fn begin_account_change(&self, id: &str) -> Result<AccountChange<'_>, HaloError> {
        if !self.accounts()?.changing.insert(id.to_owned()) {
            return Err(HaloError::in_use(
                "This server account is being updated. Try again.".into(),
            ));
        }
        Ok(AccountChange {
            registry: self,
            id: id.to_owned(),
        })
    }

    /// Check both sides of the one-server-per-user mapping before reusing
    /// a client or its unlocked keys. The file and cache may differ.
    fn checked_account(
        self: &Arc<Self>,
        accounts: &Accounts,
        record: &AccountRecord,
    ) -> Result<Arc<ServerAccount>, HaloError> {
        let url = ServerUrl::parse(&record.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
        for (id, account) in &accounts.map {
            if (id == &record.account_id) != (account.shared.url == url) {
                return Err(HaloError::invalid(
                    "The server and account don't match the saved account.",
                ));
            }
        }
        match accounts.get(&record.account_id) {
            Some(account) => Ok(account),
            None => ServerAccount::new(self, record.clone(), self.server_timing()),
        }
    }

    fn save_sign_in(
        self: &Arc<Self>,
        record: AccountRecord,
    ) -> Result<(Arc<ServerAccount>, PreparedSync), HaloError> {
        let mut accounts = self.accounts()?;
        let mut all = read_accounts(self.root())?;
        for other in &all {
            if other.url == record.url && other.account_id != record.account_id {
                return Err(HaloError::invalid(&format!(
                    "This server already has an account on this Mac or iPhone ({}). Sign out of it and remove it first.",
                    other.username
                )));
            }
            if other.account_id == record.account_id && other.url != record.url {
                return Err(HaloError::invalid(
                    "This account ID is already used by a different server.",
                ));
            }
        }
        let account = self.checked_account(&accounts, &record)?;
        // Only a live session needs protection against a failed replacement.
        let prepared = account
            .shared
            .prepare_sync(account.status() != ServerStatus::SignedOut)?;
        match all.iter_mut().find(|a| a.account_id == record.account_id) {
            Some(existing) => *existing = record.clone(),
            None => all.push(record.clone()),
        }
        write_accounts(self.root(), &all)?;
        accounts
            .map
            .insert(record.account_id.clone(), account.clone());
        lock(&account.shared.inner).record = record;
        Ok((account, prepared))
    }

    /// Everything after the server accepted a sign-in: the account record,
    /// the new session, the old session's revocation, the sync driver.
    fn finish_sign_in(
        self: &Arc<Self>,
        api: ApiClient,
        url: &ServerUrl,
        username: &str,
        resp: SignInResponse,
    ) -> Result<ServerSignedIn, HaloError> {
        let record = AccountRecord {
            account_id: resp.user_id.to_string(),
            url: url.to_string(),
            username: username.to_owned(),
            user_id: resp.user_id,
            device_id: resp.device_id,
            source: resp.source.into(),
        };
        let (_change, (account, prepared)) = self
            .begin_account_change(&record.account_id)
            .and_then(|change| self.save_sign_in(record).map(|account| (change, account)))
            .inspect_err(|_| {
                // A rejected sign-in already registered a device.
                let _ = block_on(api.sign_out(&resp.access));
            })?;
        // The new session replaces the old one; the keys stay if unlocked. A
        // device still signed in is revoked on the server first (best effort),
        // so signing in again leaves no live device behind. Its sync stops
        // before that, so its own sign-out doesn't lock this account's vaults.
        let (old, driver) = {
            let mut inner = lock(&account.shared.inner);
            inner.recovery.clear();
            (inner.session.take(), inner.sync.take())
        };
        if let Some(driver) = driver {
            driver.stop();
        }
        if let Some(old) = old {
            account.shared.revoke_session(&old);
        }
        let session = Arc::new(Session::signed_in(api, &resp, account.shared.new_sink()));
        account.shared.install_sync(session, prepared);
        Ok(ServerSignedIn {
            account,
            refresh_token: resp.refresh.clone(),
            has_key_pair: resp.has_keypair,
        })
    }

    fn account_from(
        self: &Arc<Self>,
        accounts: &mut Accounts,
        record: AccountRecord,
    ) -> Result<Arc<ServerAccount>, HaloError> {
        let account = self.checked_account(accounts, &record)?;
        accounts.map.insert(record.account_id, account.clone());
        Ok(account)
    }
}

#[uniffi::export]
impl VaultRegistry {
    /// Every server account in `servers.json` (signed in or not).
    pub fn server_accounts(self: Arc<Self>) -> Result<Vec<Arc<ServerAccount>>, HaloError> {
        let mut accounts = self.accounts()?;
        let records = read_accounts(self.root())?;
        records
            .into_iter()
            .map(|r| self.account_from(&mut accounts, r))
            .collect()
    }

    pub fn server_account(
        self: Arc<Self>,
        account_id: String,
    ) -> Result<Arc<ServerAccount>, HaloError> {
        let mut accounts = self.accounts()?;
        let record = read_accounts(self.root())?
            .into_iter()
            .find(|r| r.account_id == account_id)
            .ok_or_else(HaloError::not_found)?;
        self.account_from(&mut accounts, record)
    }

    /// Signs in (registering this device) and starts syncing the account's
    /// vaults on this device. Signing in again to the same server and user
    /// (after `SignedOut`) reuses the account and its vaults; a device still
    /// signed in there is revoked on the server first. Another user on
    /// a server that already has an account is refused: sign that one out
    /// and remove it first.
    ///
    /// Without a code, an account that needs one answers `TotpRequired`; a
    /// directory account that hasn't set up an authenticator answers
    /// `TotpEnrolment` (finish with `enrol_totp_on_server`). Nothing is
    /// stored until the sign-in succeeds.
    pub fn sign_in_to_server(
        self: Arc<Self>,
        request: ServerSignIn,
    ) -> Result<ServerSignInOutcome, HaloError> {
        let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
        let api = ApiClient::new(url.clone());
        let mut wire = SignInRequest {
            username: request.username.trim().to_owned(),
            password: request.password,
            totp: request.totp.trim().to_owned(),
            device: DeviceInfo {
                name: request.device_name,
                platform: request.platform,
            },
        };
        let result = block_on(api.sign_in_answer(&wire))?;
        wire.password.zeroize();
        match result.map_err(|e| from_client(e, url.host()))? {
            SignInAnswer::SignedIn(resp) => {
                let signed_in = self.finish_sign_in(api, &url, &wire.username, resp)?;
                Ok(ServerSignInOutcome::SignedIn { signed_in })
            }
            SignInAnswer::TotpRequired => Ok(ServerSignInOutcome::TotpRequired),
            SignInAnswer::TotpEnrolment(info) => {
                self.accounts()?
                    .remember_enrolment(&info.token, &url.to_string(), &wire.username);
                Ok(ServerSignInOutcome::TotpEnrolment {
                    info: TotpEnrolmentInfo {
                        token: info.token,
                        secret_base32: info.secret_base32,
                        otpauth_uri: info.otpauth_uri,
                    },
                })
            }
        }
    }

    /// Confirms a directory account's first authenticator code and signs in
    /// (registering this device), exactly as `sign_in_to_server` does when it
    /// signs in. An expired or used token is `signInFailed`: sign in again.
    pub fn enrol_totp_on_server(
        self: Arc<Self>,
        request: ServerTotpEnrolment,
    ) -> Result<ServerSignedIn, HaloError> {
        let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
        // Only a token this registry issued for this server is sent: the
        // reply names no user, so the username comes from that sign-in. The
        // entry is kept until the server says the token is spent: a wrong
        // code or a network failure leaves it usable.
        let url_text = url.to_string();
        let username = self.accounts()?.find_enrolment(&request.token, &url_text);
        let mut request = request;
        let Some(username) = username else {
            request.token.zeroize();
            request.totp.zeroize();
            return Err(enrolment_expired());
        };
        let api = ApiClient::new(url.clone());
        let mut wire = EnrolTotpRequest {
            enrolment_token: std::mem::take(&mut request.token),
            totp: request.totp.trim().to_owned(),
            device: DeviceInfo {
                name: request.device_name,
                platform: request.platform,
            },
        };
        request.totp.zeroize();
        let result = block_on(api.enrol_totp(&wire));
        let keep = match &result {
            Err(_) => true,
            Ok(Ok(_)) => false,
            Ok(Err(e)) => enrolment_survives(e),
        };
        // Forget before zeroizing (it hashes the token), and zeroize even if
        // the account list can't be read.
        let forgotten = if keep {
            Ok(())
        } else {
            self.accounts()
                .map(|mut accounts| accounts.forget_enrolment(&wire.enrolment_token, &url_text))
        };
        wire.enrolment_token.zeroize();
        wire.totp.zeroize();
        forgotten?;
        let resp = result?.map_err(|e| match e {
            ClientError::Api { ref error, .. } if error.code == ErrorCode::InvalidCredentials => {
                wrong_enrolment_code()
            }
            e => from_client(e, url.host()),
        })?;
        self.finish_sign_in(api, &url, &username, resp)
    }

    /// Forgets an account that no vault uses any more. A signed-in device is
    /// revoked on the server first (best effort), so no live device is left
    /// behind.
    pub fn remove_server_account(&self, account_id: String) -> Result<(), HaloError> {
        let _change = self.begin_account_change(&account_id)?;
        if !self.server_entries(&account_id).is_empty() {
            return Err(HaloError::in_use(
                "Remove this server's vaults from this device first.".into(),
            ));
        }
        let account = {
            let mut accounts = self.accounts()?;
            let mut all = read_accounts(self.root())?;
            all.retain(|a| a.account_id != account_id);
            write_accounts(self.root(), &all)?;
            accounts.map.remove(&account_id)
        };
        if let Some(account) = account {
            account.shared.revoke_on_server();
            account.shared.stop();
        }
        Ok(())
    }
}

/// `GET /invite/{token}` for an invite link: who it is for.
#[uniffi::export]
pub fn server_invite_info(url: String, token: String) -> Result<ServerInvite, HaloError> {
    let url = ServerUrl::parse(&url).map_err(|e| HaloError::invalid(&e.to_string()))?;
    let host = url.host().to_owned();
    let info = block_on(ApiClient::new(url).invite(&token))?.map_err(|e| from_client(e, &host))?;
    Ok(ServerInvite {
        username: info.username,
        server: info.server,
    })
}

impl VaultRegistry {
    pub(crate) fn accounts(&self) -> Result<MutexGuard<'_, Accounts>, HaloError> {
        self.server_accounts_slot()
            .lock()
            .map_err(|_| HaloError::unexpected("Halo's server list failed. Restart Halo."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_testing::{eventually, Device, Harness};
    use crate::{Position, VaultKind, VaultState};

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    /// Final review M1: signing in again while signed in revokes the old
    /// device on the server, and the account's vaults stay open.
    #[test]
    fn signing_in_again_revokes_the_previous_device() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        eventually("synced", || a.status() == ServerStatus::Synced);
        let first = Uuid::parse_str(&a.info().device_id).unwrap();

        // A detached refresh may still hold the old sink after driver shutdown.
        let old_sink = lock(&a.shared.active_sink).upgrade().unwrap();
        let again = h.sign_in(&mac);
        assert!(Arc::ptr_eq(&again.account, &a));
        assert!(old_sink.save_refresh_token("late").is_err());
        assert!(!lock(&mac.listener.tokens)
            .iter()
            .any(|token| token == "late"));
        let second = Uuid::parse_str(&a.info().device_id).unwrap();
        assert_ne!(first, second);
        let revoked =
            |id: Uuid| {
                h.admin(h.server.state.db().run(
                    move |conn| -> Result<_, halo_server::StoreError> {
                        halo_server::store::get_device(conn, id)
                    },
                ))
                .unwrap()
                .expect("the device exists")
                .revoked_at
                .is_some()
            };
        assert!(revoked(first), "the old device is revoked");
        assert!(!revoked(second));
        let core = mac.registry.core(entry.id.clone()).unwrap();
        eventually("synced again", || {
            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(core.state(), VaultState::Unlocked);
        assert_eq!(a.status(), ServerStatus::Synced);
    }

    /// Final review M2: a disabled account says so instead of "Sign in again".
    #[test]
    fn a_disabled_account_says_so() {
        let api = |code: ErrorCode| ClientError::Api {
            status: 403,
            error: halo_server_api::ApiError::new(code, "user disabled"),
        };
        for e in [
            api(ErrorCode::UserDisabled),
            ClientError::SignedOut(Some(ErrorCode::UserDisabled)),
        ] {
            let mapped = from_client(e, "halo.example.com");
            assert_eq!(mapped.kind(), ErrorKind::SignedOut);
            assert_eq!(
                mapped.to_string(),
                "This account is disabled. Ask your server's admin."
            );
        }
        let revoked = from_client(api(ErrorCode::DeviceRevoked), "halo.example.com");
        assert_eq!(revoked.to_string(), "Sign in to halo.example.com again.");

        let h = Harness::new();
        h.admin(halo_server::admin::set_disabled(
            &h.server.state,
            &halo_server::audit::AuditActor::system(),
            h.user.id,
            true,
        ))
        .unwrap();
        let mac = Device::new("Mac");
        let err = mac
            .registry
            .clone()
            .sign_in_to_server(h.sign_in_form("Mac"))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "This account is disabled. Ask your server's admin."
        );
    }

    #[test]
    fn another_server_cannot_reuse_a_saved_or_cached_account_id() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let original = AccountRecord {
            account_id: h.user.id.to_string(),
            url: "https://other.example".into(),
            username: "other".into(),
            user_id: h.user.id,
            device_id: Uuid::new_v4(),
            source: AccountSource::Local,
        };
        let sign_in = || {
            mac.registry
                .clone()
                .sign_in_to_server(h.sign_in_form("Mac"))
        };
        write_accounts(mac.dir.path(), std::slice::from_ref(&original)).unwrap();
        assert_eq!(kind(sign_in()), ErrorKind::Invalid);
        assert_eq!(
            read_accounts(mac.dir.path()).unwrap(),
            std::slice::from_ref(&original)
        );

        let cached = mac
            .registry
            .clone()
            .server_account(original.account_id.clone())
            .unwrap();
        fs::remove_file(accounts_path(mac.dir.path())).unwrap();
        assert_eq!(kind(sign_in()), ErrorKind::Invalid);
        assert!(read_accounts(mac.dir.path()).unwrap().is_empty());
        assert_eq!(cached.status(), ServerStatus::SignedOut);
        assert_eq!(lock(&cached.shared.inner).record, original);
    }

    #[test]
    fn concurrent_account_edits_keep_unrelated_records() {
        let mac = Device::new("Mac");
        let registry = &mac.registry;
        let records = (0..8)
            .map(|i| {
                let user_id = Uuid::new_v4();
                AccountRecord {
                    account_id: user_id.to_string(),
                    url: format!("https://server{i}.example"),
                    username: "ada".into(),
                    user_id,
                    device_id: Uuid::new_v4(),
                    source: AccountSource::Local,
                }
            })
            .collect::<Vec<_>>();
        write_accounts(mac.dir.path(), &records[..4]).unwrap();
        let barrier = std::sync::Barrier::new(records.len());
        std::thread::scope(|scope| {
            for (i, record) in records.iter().enumerate() {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    if i < 4 {
                        registry
                            .remove_server_account(record.account_id.clone())
                            .unwrap();
                    } else {
                        registry.save_sign_in(record.clone()).unwrap();
                    }
                });
            }
        });
        let mut saved = read_accounts(mac.dir.path()).unwrap();
        saved.sort_by(|a, b| a.url.cmp(&b.url));
        assert_eq!(saved, records[4..]);
        let id = &saved[0].account_id;
        let _change = registry.begin_account_change(id).unwrap();
        assert_eq!(
            kind(registry.remove_server_account(id.clone())),
            ErrorKind::InUse
        );
        assert_eq!(registry.clone().server_accounts().unwrap().len(), 4);
    }

    #[test]
    fn failed_registry_writes_preserve_the_cached_account() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let account = h.sign_in(&mac).account;
        let before = account.info();
        fs::create_dir(mac.dir.path().join("servers.json.tmp")).unwrap();
        assert!(mac
            .registry
            .clone()
            .sign_in_to_server(h.sign_in_form("Mac"))
            .is_err());
        assert_eq!(account.info(), before);
        assert!(mac
            .registry
            .remove_server_account(before.account_id.clone())
            .is_err());
        let listed = mac
            .registry
            .clone()
            .server_account(before.account_id)
            .unwrap();
        assert!(Arc::ptr_eq(&listed, &account));
    }

    #[test]
    fn unreadable_vault_preserves_old_session_on_sign_in() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        // Obstruct the database before a sync callback can open it.
        let entry = mac
            .registry
            .add_server_entry(
                Uuid::new_v4(),
                &h.server.url(),
                &h.user.id.to_string(),
                "Broken",
            )
            .unwrap();
        fs::create_dir(
            mac.dir
                .path()
                .join("vaults")
                .join(entry.id)
                .join("halo.sqlite"),
        )
        .unwrap();
        // Fresh sign-in succeeds. Replacing that live session must fail safely.
        let account = h.sign_in(&mac).account;
        let before = account.info();
        let old = account.shared.session().unwrap();
        let path = mac.dir.path().join(ACCOUNTS_FILE);
        let saved = fs::read(&path).unwrap();
        assert!(mac
            .registry
            .clone()
            .sign_in_to_server(h.sign_in_form("Mac"))
            .is_err());
        assert_eq!(account.info(), before);
        assert_eq!(fs::read(path).unwrap(), saved);
        assert!(Arc::ptr_eq(&old, &account.shared.session().unwrap()));
    }

    #[test]
    fn sign_in_records_the_account() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let mut bad = h.sign_in_form("Mac");
        bad.totp = "000000".into();
        assert_eq!(
            kind(mac.registry.clone().sign_in_to_server(bad)),
            ErrorKind::SignInFailed
        );
        let mut public = h.sign_in_form("Mac");
        public.url = "http://halo.example.com".into();
        assert_eq!(
            kind(mac.registry.clone().sign_in_to_server(public)),
            ErrorKind::Invalid
        );
        let signed = h.sign_in(&mac);
        assert!(!signed.has_key_pair);
        assert!(!signed.refresh_token.is_empty());
        let info = signed.account.info();
        assert_eq!(info.account_id, h.user.id.to_string());
        assert_eq!(info.username, "ada");
        assert_eq!(info.host, "127.0.0.1");
        assert!(info.plain_http);
        assert!(!info.key_pair_unlocked);
        assert!(!format!("{signed:?}").contains(&signed.refresh_token));
        let listed = mac.registry.clone().server_accounts().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(Arc::ptr_eq(&listed[0], &signed.account));
        let text = std::fs::read_to_string(mac.dir.path().join(ACCOUNTS_FILE)).unwrap();
        assert!(text.contains("\"username\": \"ada\""));
        assert!(!text.contains(&signed.refresh_token));
        eventually("synced", || signed.account.status() == ServerStatus::Synced);
    }

    #[test]
    fn the_key_pair_is_set_up_once_and_unlocked_elsewhere() {
        let h = Harness::new();
        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
        let a = h.sign_in(&mac).account;
        let b = h.sign_in(&phone).account;
        let stale = b.begin_key_pair_unlock().unwrap();
        let b = h.sign_in(&phone).account;
        assert_eq!(
            kind(stale.unlock_key_pair("pw".into())),
            ErrorKind::SignedOut
        );
        assert_eq!(kind(b.unlock_key_pair("pw".into())), ErrorKind::NoKeyPair);
        let setup = a.setup_key_pair("correct horse".into()).unwrap();
        assert_eq!(setup.private_key.bytes.len(), 64);
        assert!(a.info().key_pair_unlocked);
        assert_eq!(
            kind(b.setup_key_pair("other".into())),
            ErrorKind::KeyPairExists
        );
        assert_eq!(
            kind(b.unlock_key_pair("wrong".into())),
            ErrorKind::WrongPassphrase
        );
        let opened = b.unlock_key_pair("correct horse".into()).unwrap();
        assert_eq!(opened.bytes, setup.private_key.bytes);
        let recovered = b
            .unlock_key_pair_with_recovery(setup.recovery_code.to_lowercase())
            .unwrap();
        assert_eq!(recovered.bytes, setup.private_key.bytes);

        a.change_passphrase("correct horse".into(), "battery staple".into())
            .unwrap();
        assert_eq!(
            kind(b.unlock_key_pair("correct horse".into())),
            ErrorKind::WrongPassphrase
        );
        assert!(b.unlock_key_pair("battery staple".into()).is_ok());
        assert_eq!(
            kind(a.change_passphrase("nope".into(), "x".into())),
            ErrorKind::WrongPassphrase
        );
    }

    #[test]
    fn locking_the_key_pair_forgets_it_until_it_is_unlocked_again() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        let setup = a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Team".into()).unwrap();
        let core = mac.registry.core(entry.id.clone()).unwrap();
        core.lock();

        let stale = a.begin_key_pair_unlock().unwrap();
        a.lock_key_pair();
        assert_eq!(kind(stale.unlock_key_pair("pw".into())), ErrorKind::Locked);
        assert!(!a.info().key_pair_unlocked);
        assert_eq!(kind(a.unlock_vault(entry.id.clone())), ErrorKind::Locked);
        assert_eq!(kind(a.create_vault("Other".into())), ErrorKind::Locked);
        assert_eq!(core.state(), VaultState::Locked);
        eventually("still syncing", || a.status() == ServerStatus::Synced);

        // The Keychain's bytes (resume) open it again, as the passphrase does.
        a.resume(String::new(), Some(setup.private_key.bytes.clone()))
            .unwrap();
        assert!(a.info().key_pair_unlocked);
        a.unlock_vault(entry.id.clone()).unwrap();
        assert_eq!(core.state(), VaultState::Unlocked);
        a.lock_key_pair();
        a.unlock_key_pair("pw".into()).unwrap();
        assert_eq!(
            kind(stale.unlock_key_pair_with_recovery(setup.recovery_code)),
            ErrorKind::Locked
        );
        assert!(a.info().key_pair_unlocked);
    }

    #[test]
    fn vaults_are_created_attached_and_unlocked_with_the_key_pair() {
        let h = Harness::new();
        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
        let a = h.sign_in(&mac).account;
        let b = h.sign_in(&phone).account;
        assert_eq!(kind(a.create_vault("Team".into())), ErrorKind::Locked);
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Team".into()).unwrap();
        assert_eq!(
            entry.kind,
            VaultKind::Server {
                url: h.server.url(),
                account_id: h.user.id.to_string()
            }
        );
        let core_a = mac.registry.core(entry.id.clone()).unwrap();
        assert_eq!(core_a.state(), VaultState::Unlocked);
        let on_server = h
            .admin(halo_server::admin::list_vaults(&h.server.state))
            .unwrap();
        assert_eq!(on_server.len(), 1);
        let folder = core_a
            .create_folder(None, "Lab".into(), Position::End)
            .unwrap();

        b.unlock_key_pair("pw".into()).unwrap();
        let listed = b.list_vaults().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].vault_id, entry.id);
        assert_eq!(listed[0].entry_id, None);
        let attached = b.attach_vault(entry.id.clone()).unwrap();
        assert_eq!(kind(b.attach_vault(entry.id.clone())), ErrorKind::Invalid);
        let core_b = phone.registry.core(attached.id.clone()).unwrap();
        eventually("the phone pulled", || {
            core_b.vault_name().ok().flatten().as_deref() == Some("Team")
                && core_b.node(folder.clone()).is_ok()
        });
        assert_eq!(
            b.list_vaults().unwrap()[0].entry_id,
            Some(attached.id.clone())
        );

        core_b.rename(folder.clone(), "Lab 2".into()).unwrap();
        eventually("the Mac got the rename", || {
            core_a.node(folder.clone()).map(|n| n.name).ok().as_deref() == Some("Lab 2")
        });
        eventually("statuses", || {
            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
                && !mac.listener.vault_status.lock().unwrap().is_empty()
        });

        core_b.lock();
        let key = b.unlock_vault(attached.id.clone()).unwrap();
        assert_eq!(key.bytes.len(), 32);
        assert_eq!(core_b.state(), VaultState::Unlocked);
        assert_eq!(
            kind(b.attach_vault(Uuid::new_v4().to_string())),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn resume_on_launch_saves_rotated_tokens_through_the_listener() {
        let h = Harness::new();
        let mut mac = Device::new("Mac");
        let signed = h.sign_in(&mac);
        let setup = signed.account.setup_key_pair("pw".into()).unwrap();
        let entry = signed.account.create_vault("Home".into()).unwrap();
        let account_id = signed.account.info().account_id;
        let refresh = signed.refresh_token.clone();
        signed.account.sign_out_locally_for_tests();
        drop(signed);
        mac.relaunch();

        let account = mac.registry.clone().server_account(account_id).unwrap();
        let broken = mac
            .registry
            .add_server_entry(
                Uuid::new_v4(),
                &account.shared.url.to_string(),
                &account.account_id(),
                "Unavailable",
            )
            .unwrap();
        fs::create_dir(
            mac.dir
                .path()
                .join("vaults")
                .join(broken.id)
                .join("halo.sqlite"),
        )
        .unwrap();
        assert_eq!(account.status(), ServerStatus::SignedOut);
        account.set_listener(Some(mac.listener.clone()));
        account
            .resume(refresh, Some(setup.private_key.bytes.clone()))
            .unwrap();
        // The first use refreshes; the new token reaches the listener first.
        eventually("token saved", || {
            !mac.listener.tokens.lock().unwrap().is_empty()
        });
        eventually("synced", || account.status() == ServerStatus::Synced);
        account.unlock_vault(entry.id.clone()).unwrap();
        assert!(account.info().key_pair_unlocked);
        assert_eq!(account.info().passphrase_every_days, None);
        assert_eq!(
            kind(account.resume("x".into(), Some(vec![1, 2, 3]))),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn revocation_blocks_a_fetched_key_pair_before_the_driver_halts() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let fetched = a.keys_copy().unwrap();
        a.stop_sync_for_tests();
        a.lock_key_pair();
        let attempt = a.begin_key_pair_unlock().unwrap();
        attempt.started.session.invalidate();
        assert!(!attempt.is_current());
        assert_eq!(kind(attempt.install(fetched)), ErrorKind::SignedOut);
        assert!(!a.info().key_pair_unlocked);
    }

    #[test]
    fn revocation_before_grant_install_does_not_wait_for_the_observer() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        let core = mac.registry.core(entry.id).unwrap();
        a.stop_sync_for_tests();
        core.lock();
        let mut header = core.locked_header().unwrap();
        // A stopped driver may still deliver its last lock notification.
        // Use a session never given to a driver to isolate the install check.
        let session = Arc::new(Session::resume(
            a.shared.api.clone(),
            "unused".into(),
            a.shared.new_sink(),
        ));
        header.session = Some(session.clone());
        let keys = a.keys_copy().unwrap();
        block_on(session.mark_signed_out(None)).unwrap();
        // An unlock normally consumes this marker and rewrites restored records.
        let pending = halo_core_store::sync_keys::RESTAMP_PENDING;
        core.set_meta(pending, Some(b"1")).unwrap();
        assert_eq!(
            kind(core.unlock_with_grant_for(header, &keys, &a.pins().unwrap())),
            ErrorKind::SignedOut
        );
        assert_eq!(core.state(), VaultState::Locked);
        assert_eq!(
            core.meta(pending).unwrap().as_deref(),
            Some(b"1".as_slice())
        );
    }

    #[test]
    fn sign_out_locks_the_vaults_and_forgets_the_keys() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        a.change_password(
            "password-1".into(),
            "password-2".into(),
            h.server.totp(&h.user),
        )
        .unwrap();
        // A conversion may still hold this session before its iCloud entry
        // becomes visible to the sign-out sweep. No stream event will help.
        a.stop_sync_for_tests();
        let captured = a.shared.session().unwrap();
        assert!(a.sign_out());
        assert!(captured.signed_in_guard().is_err());
        assert_eq!(a.status(), ServerStatus::SignedOut);
        let core = mac.registry.core(entry.id.clone()).unwrap();
        assert_eq!(core.state(), VaultState::Locked);
        assert_eq!(kind(a.unlock_vault(entry.id.clone())), ErrorKind::Locked);
        assert_eq!(kind(a.list_vaults()), ErrorKind::SignedOut);
        assert_eq!(
            kind(mac.registry.remove_server_account(a.info().account_id)),
            ErrorKind::InUse
        );
        // Signing in again (new password) reuses the account and its vault.
        let mut form = h.sign_in_form("Mac");
        form.password = "password-2".into();
        let again = mac
            .registry
            .clone()
            .sign_in_to_server(form)
            .unwrap()
            .signed_in();
        assert!(Arc::ptr_eq(&again.account, &a));
        assert!(again.has_key_pair);
        a.unlock_key_pair("pw".into()).unwrap();
        a.unlock_vault(entry.id.clone()).unwrap();
        eventually("synced", || {
            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
        });
        mac.registry.remove(entry.id, true).unwrap();
        assert!(a.sign_out());
        mac.registry
            .remove_server_account(a.info().account_id)
            .unwrap();
        assert!(mac.registry.clone().server_accounts().unwrap().is_empty());
    }

    #[test]
    fn removing_a_server_vault_stops_its_sync_first() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        let core = mac.registry.core(entry.id.clone()).unwrap();
        let vault = core.header_vault_id().unwrap();
        assert_eq!(a.syncing_vaults(), vec![vault]);
        let prepared = a.shared.prepare_sync(true).unwrap();
        mac.registry.remove(entry.id.clone(), false).unwrap();
        a.shared.install_sync(a.shared.session().unwrap(), prepared);
        assert!(a.syncing_vaults().is_empty());
        assert!(core.server_hook.lock().unwrap().is_none());
        assert_eq!(core.state(), VaultState::Locked);
        assert_eq!(a.vault_status(entry.id), None);
    }

    #[test]
    fn sign_out_is_local_even_when_the_server_cant_be_told() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(halo_server::testing::TestServer::start());
        let user = rt.block_on(server.add_user("ada", "password-1"));
        let mac = Device::new("Mac");
        let signed = mac
            .registry
            .clone()
            .sign_in_to_server(ServerSignIn {
                url: server.url(),
                username: "ada".into(),
                password: "password-1".into(),
                totp: server.totp(&user),
                device_name: "Mac".into(),
                platform: "test".into(),
            })
            .unwrap()
            .signed_in();
        let a = signed.account;
        a.set_listener(Some(mac.listener.clone()));
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        let captured = a.shared.session().unwrap();
        rt.block_on(server.stop());
        assert!(!a.sign_out(), "the server was gone");
        assert!(captured.signed_in_guard().is_err());
        assert_eq!(a.status(), ServerStatus::SignedOut);
        let core = mac.registry.core(entry.id).unwrap();
        assert_eq!(core.state(), VaultState::Locked);
        assert!(*mac.listener.status.lock().unwrap() > 0);
    }

    #[test]
    fn removing_a_signed_in_account_revokes_its_device_and_renames_work() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.rename_device("Desk Mac".into()).unwrap();
        let devices = h
            .admin(halo_server::admin::list_devices(&h.server.state))
            .unwrap();
        assert_eq!(devices[0].device.name, "Desk Mac");
        assert!(devices[0].device.revoked_at.is_none());
        mac.registry
            .remove_server_account(a.info().account_id)
            .unwrap();
        let devices = h
            .admin(halo_server::admin::list_devices(&h.server.state))
            .unwrap();
        assert!(devices[0].device.revoked_at.is_some());
        // A launch with no token in the Keychain means "sign in again".
        let b = Device::new("iPhone");
        let account = h.sign_in(&b).account;
        account.sign_out_locally_for_tests();
        assert_eq!(
            kind(account.resume(String::new(), None)),
            ErrorKind::SignedOut
        );
    }
}

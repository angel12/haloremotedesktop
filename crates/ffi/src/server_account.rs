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
//! `account_id` is the server's user id. Secrets never touch the disk here:
//! the refresh token and the private key bytes are handed to Swift for the
//! Keychain ([`ServerAccountListener::save_refresh_token`], [`KeyHandoff`])
//! and given back on launch ([`ServerAccount::resume`]).
//!
//! Like the rest of the FFI these calls block (network included): call them
//! off the main thread, and never from inside a listener callback.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use halo_core_vault::{
    commit_cak, commit_vault_key, create_user_keys, open_vault_key, seal_cak, seal_vault_key,
    RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey,
};
use halo_server_api::{
    Blob, ChangePasswordRequest, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair,
    PassphraseUpdate, SignInRequest, MAX_CHANGES_LIMIT,
};
use halo_sync_http::{
    ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
    TokenSink,
};
use halo_vault_log::{genesis_entry, PublicKeys};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{HaloCore, KeyHandoff};
use crate::registry::{VaultEntry, VaultRegistry};
use crate::server_vault::ServerEngine;

/// The `POST /vaults` body for a new server vault: a genesis signed by `keys`
/// (the creator, key generation 1, credentials-all generation 2) and a fresh
/// credentials-all key sealed to them next to the vault key `wrapped_vk`.
///
/// Until the shared-vault client lands nothing else uses the credentials-all
/// key: the sealed copy on the server is the only one, which the creator can
/// still open with their key pair.
pub(crate) fn create_vault_request(
    keys: &UserKeyPair,
    user: Uuid,
    vault: Uuid,
    vk: &VaultKey,
    wrapped_vk: Vec<u8>,
) -> Result<CreateVaultRequest, HaloError> {
    let public = keys.public();
    let cak = VaultKey::generate();
    let wrapped_cak = seal_cak(&public, vault, user, &cak).map_err(vault_error)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let unsigned = genesis_entry(
        vault,
        now,
        user,
        PublicKeys {
            x25519: public.x25519,
            ed25519: public.ed25519,
        },
        1,
        commit_vault_key(vk, vault, 1),
        2,
        commit_cak(&cak, vault, 2),
    );
    let message = unsigned.signing_message().map_err(log_error)?;
    let genesis = unsigned
        .into_signed(keys.sign(&message))
        .map_err(log_error)?;
    Ok(CreateVaultRequest {
        id: vault,
        genesis: Blob(genesis.to_bytes().to_vec()),
        wrapped_vk: Blob(wrapped_vk),
        wrapped_cak: Blob(wrapped_cak),
    })
}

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

fn log_error(err: halo_vault_log::LogError) -> HaloError {
    HaloError::invalid(&format!("Couldn't build the vault's membership log: {err}"))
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
}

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
    Ok(file.accounts)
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
}

/// An invite link's details (`GET /invite/{token}`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerInvite {
    pub username: String,
    pub server: String,
}

/// Implemented in Swift. Called on Halo's sync thread with no lock held:
/// don't call blocking `ServerAccount` methods from inside.
#[uniffi::export(with_foreign)]
pub trait ServerAccountListener: Send + Sync {
    /// Store the rotated refresh token (replacing the old one) and return
    /// true only once it is stored. Until then the new session isn't used.
    fn save_refresh_token(&self, account_id: String, token: String) -> bool;
    /// `status()` or `info()` may have changed.
    fn status_changed(&self, account_id: String);
    /// `vault_status(entry_id)` may have changed.
    fn vault_status_changed(&self, entry_id: String);
    /// The vault was deleted on the server or access to it was removed:
    /// offer an export, then remove the local copy.
    fn vault_gone(&self, entry_id: String);
}

// --- errors ----------------------------------------------------------------------

/// What the app shows for a disabled account (at sign-in, or a call the
/// server refuses because of it). Still `SignedOut`: signing in is the way
/// back once an admin enables it.
const ACCOUNT_DISABLED: &str = "This account is disabled. Ask your server's admin.";

pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
    use ErrorKind as K;
    match e {
        ClientError::SignedOut(Some(ErrorCode::UserDisabled)) => {
            HaloError::new(K::SignedOut, ACCOUNT_DISABLED, false)
        }
        ClientError::Unreachable(_) => HaloError::new(
            K::ServerUnreachable,
            format!("Can't reach {host}. Check the address and your connection."),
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
            code if code.requires_sign_in() => {
                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
            }
            ErrorCode::Unauthorized => {
                HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
            }
            ErrorCode::WeakPassword | ErrorCode::BadRequest => {
                HaloError::new(K::Invalid, error.message, false)
            }
            ErrorCode::NotFound | ErrorCode::InviteInvalid => {
                HaloError::new(K::NotFound, error.message, false)
            }
            _ => HaloError::new(K::Unexpected, error.message, true),
        },
    }
}

/// True when the page is empty or at least one live record decrypts with
/// `vk` (records sealed under per-credential keys don't count either way).
fn first_page_opens(vk: &VaultKey, records: &[halo_server_api::RecordOut]) -> bool {
    use halo_core_vault::{open, Envelope, RecordAad};
    let mut tried = false;
    for r in records.iter().filter(|r| !r.deleted) {
        let (Ok(id), Ok(env)) = (
            Uuid::parse_str(&r.id),
            Envelope::from_bytes(r.envelope.as_bytes()),
        ) else {
            continue;
        };
        tried = true;
        let aad = RecordAad {
            record_id: id,
            record_type: &r.rtype,
            schema_version: r.schema,
        };
        if open(vk, env.key_id, &aad, &env).is_ok() {
            return true;
        }
    }
    !tried
}

fn vault_error(e: halo_core_vault::VaultError) -> HaloError {
    HaloError::from_vault(e)
}

// --- the account -------------------------------------------------------------------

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
}

struct Shared {
    registry: Weak<VaultRegistry>,
    root: PathBuf,
    url: ServerUrl,
    api: ApiClient,
    inner: Mutex<Inner>,
    listener: Mutex<Option<Arc<dyn ServerAccountListener>>>,
    timing: Timing,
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
}

impl TokenSink for Sink {
    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        let shared = self.shared.upgrade().ok_or("the account was closed")?;
        let listener = lock(&shared.listener)
            .clone()
            .ok_or("no listener to store the token")?;
        let account = shared.account_id();
        if listener.save_refresh_token(account, token.to_owned()) {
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

    fn vault_state(&self, vault: Uuid, _state: SyncState) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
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
}

impl Shared {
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
        driver.add_vault(vault, Arc::new(ServerEngine { sync }));
        let weak = Arc::downgrade(self);
        core.set_server_hook(Some(Arc::new(move || {
            if let Some(shared) = weak.upgrade() {
                if let Some(driver) = lock(&shared.inner).sync.as_ref() {
                    driver.local_change(vault);
                }
            }
        })));
        Ok(())
    }

    /// (Re)starts the driver with `session` and every server vault of this account.
    fn start(self: &Arc<Self>, session: Arc<Session>) -> Result<(), HaloError> {
        let observer = Arc::new(Observer {
            shared: Arc::downgrade(self),
        });
        let driver = ServerSync::start(runtime()?.handle(), session.clone(), observer, self.timing);
        {
            let mut inner = lock(&self.inner);
            inner.session = Some(session);
            inner.gone.clear();
            if let Some(old) = inner.sync.replace(driver) {
                old.stop();
            }
        }
        let registry = self.registry()?;
        crate::server_move::repair_moves(&registry, &self.account_id(), &self.sync_label())?;
        for entry in self.entries() {
            let core = registry.core(entry.id.clone())?;
            self.attach_sync(&entry.id, &core)?;
        }
        Ok(())
    }

    /// Stops syncing one vault: its worker and the core's outbox hook. Before
    /// the vault is removed or locked for good.
    fn detach(&self, core: &Arc<HaloCore>) {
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
        let driver = {
            let mut inner = lock(&self.inner);
            inner.session = None;
            inner.keys = None;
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
        matches!(result, Ok(Ok(())) | Ok(Err(ClientError::SignedOut(_))))
    }

    fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
        lock(&self.inner)
            .keys
            .as_ref()
            .map(UserKeyPair::public)
            .ok_or_else(locked_keys)
    }

    fn with_keys<R>(&self, f: impl FnOnce(&UserKeyPair) -> R) -> Result<R, HaloError> {
        let inner = lock(&self.inner);
        let keys = inner.keys.as_ref().ok_or_else(locked_keys)?;
        Ok(f(keys))
    }

    fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
        let bytes = self.with_keys(|k| k.private_bytes())?;
        UserKeyPair::from_private_bytes(&bytes).map_err(vault_error)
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
        let pair = self
            .call(|api, access| async move { api.key_pair(&access).await })?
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
        .map_err(vault_error)?;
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
                root: registry.root().to_path_buf(),
                api: ApiClient::new(url.clone()),
                url,
                inner: Mutex::new(Inner {
                    record,
                    session: None,
                    keys: None,
                    sync: None,
                    gone: Vec::new(),
                    vault_entries: HashMap::new(),
                }),
                listener: Mutex::new(None),
                timing,
            }),
        }))
    }

    fn save_record(&self) -> Result<(), HaloError> {
        let record = lock(&self.shared.inner).record.clone();
        let mut all = read_accounts(&self.shared.root)?;
        match all.iter_mut().find(|a| a.account_id == record.account_id) {
            Some(existing) => *existing = record,
            None => all.push(record),
        }
        write_accounts(&self.shared.root, &all)
    }

    pub(crate) fn account_id(&self) -> String {
        self.shared.account_id()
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

    pub(crate) fn keys_public(&self) -> Result<UserPublicKeys, HaloError> {
        self.shared.keys_public()
    }

    pub(crate) fn keys_copy(&self) -> Result<UserKeyPair, HaloError> {
        self.shared.keys_copy()
    }

    pub(crate) fn attach(&self, entry_id: &str, core: &Arc<HaloCore>) -> Result<(), HaloError> {
        self.shared.attach_sync(entry_id, core)
    }

    /// An authenticated call; errors mapped for Swift.
    pub(crate) fn call<T, F, Fut>(&self, f: F) -> Result<T, HaloError>
    where
        F: Fn(ApiClient, Zeroizing<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        self.shared.call(f)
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
        ServerAccountInfo {
            account_id: inner.record.account_id.clone(),
            url: inner.record.url.clone(),
            host: self.shared.host(),
            username: inner.record.username.clone(),
            device_id: inner.record.device_id.to_string(),
            plain_http: self.shared.url.is_plain_http(),
            key_pair_unlocked: inner.keys.is_some(),
            passphrase_every_days: settings.and_then(|s| s.passphrase_every_days),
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
    /// in the Keychain) is `SignedOut` at once: show "Sign in again".
    pub fn resume(
        &self,
        refresh_token: String,
        private_key: Option<Vec<u8>>,
    ) -> Result<(), HaloError> {
        let refresh_token = Zeroizing::new(refresh_token);
        if refresh_token.trim().is_empty() && self.shared.session().is_err() {
            return Err(HaloError::new(
                ErrorKind::SignedOut,
                format!("Sign in to {} again.", self.shared.host()),
                false,
            ));
        }
        if let Some(bytes) = private_key {
            let bytes = Zeroizing::new(bytes);
            let keys = UserKeyPair::from_private_bytes(&bytes)
                .map_err(|_| HaloError::invalid("A server key is 64 bytes."))?;
            lock(&self.shared.inner).keys = Some(keys);
        }
        if self.shared.session().is_ok() {
            return Ok(());
        }
        let session = Arc::new(Session::resume(
            self.shared.api.clone(),
            refresh_token.to_string(),
            Arc::new(Sink {
                shared: Arc::downgrade(&self.shared),
            }),
        ));
        self.shared.start(session)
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
        let kdf = self.shared.registry()?.kdf();
        let new = create_user_keys(&passphrase, kdf).map_err(vault_error)?;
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
            Err(e) if e.status() == Some(409) => {
                return Err(HaloError::new(
                    ErrorKind::KeyPairExists,
                    "Another device already set up this account. Enter your Halo passphrase.",
                    false,
                ))
            }
            Err(e) => return Err(from_client(e, &host)),
        }
        let recovery_code = new.recovery_key.display();
        Ok(KeyPairSetup {
            recovery_code,
            private_key: self.shared.set_keys(new.keys),
        })
    }

    /// Later device (or after a sign-in): fetches the key pair and opens it
    /// with the Halo passphrase. Slow. Returns the private bytes for the Keychain.
    pub fn unlock_key_pair(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let (pair, public) = self.shared.fetch_key_pair()?;
        let keys = UserKeyPair::unwrap_with_passphrase(
            pair.wrapped_by_passphrase.as_bytes(),
            &passphrase,
            &public,
        )
        .map_err(vault_error)?;
        Ok(self.shared.set_keys(keys))
    }

    /// "Use Recovery Key instead". Slow.
    pub fn unlock_key_pair_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
        let code = Zeroizing::new(code);
        let recovery = RecoveryKey::parse(&code).map_err(vault_error)?;
        drop(code);
        let (pair, public) = self.shared.fetch_key_pair()?;
        let keys = UserKeyPair::unwrap_with_recovery(
            pair.wrapped_by_recovery.as_bytes(),
            &recovery,
            &public,
        )
        .map_err(vault_error)?;
        Ok(self.shared.set_keys(keys))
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
        .map_err(vault_error)?;
        let wrapped = keys.wrap_with_passphrase(&new, kdf).map_err(vault_error)?;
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

    /// Changes the account's password (TOTP required).
    pub fn change_password(
        &self,
        current: String,
        new: String,
        totp: String,
    ) -> Result<(), HaloError> {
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

    /// Halo locked: forgets the unlocked key pair (its secrets are zeroized
    /// on drop) and nothing else. Sync keeps running and unlocked vaults stay
    /// as they are; opening a vault from its grant, creating or attaching one
    /// needs `unlock_key_pair` (or `resume` with the Keychain's private key)
    /// again. Cheap; safe anywhere.
    pub fn lock_key_pair(&self) {
        let keys = lock(&self.shared.inner).keys.take();
        drop(keys);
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
        let mut out = Vec::new();
        for v in list.vaults {
            out.push(ServerVaultInfo {
                vault_id: v.id.to_string(),
                created_at: v.created_at,
                entry_id: registry.entry_for_vault(v.id)?.map(|e| e.id),
            });
        }
        Ok(out)
    }

    /// Creates a server vault named `name` and registers it, unlocked and syncing.
    pub fn create_vault(&self, name: String) -> Result<VaultEntry, HaloError> {
        let public = self.shared.keys_public()?;
        let (vault, user) = (Uuid::new_v4(), self.shared.user_id());
        let vk = VaultKey::generate();
        let grant = seal_vault_key(&public, vault, user, &vk).map_err(vault_error)?;
        let request =
            create_vault_request(&self.shared.keys_copy()?, user, vault, &vk, grant.clone())?;
        self.shared.call(|api, access| {
            let request = request.clone();
            async move { api.create_vault(&access, &request).await }
        })?;
        self.register(vault, vk, &grant, &name, true)
    }

    /// Adds an existing server vault to this device (`list_vaults`), unlocked
    /// and syncing. Its name arrives with the first pull: call
    /// `VaultRegistry.set_cached_name` with `HaloCore.vault_name()` then.
    pub fn attach_vault(&self, vault_id: String) -> Result<VaultEntry, HaloError> {
        let vault = Uuid::parse_str(&vault_id).map_err(|_| HaloError::not_found())?;
        let registry = self.shared.registry()?;
        if let Some(existing) = registry.entry_for_vault(vault)? {
            return Err(HaloError::invalid(&format!(
                "This vault is already on this device as \"{}\".",
                existing.name
            )));
        }
        let list = self
            .shared
            .call(|api, access| async move { api.vaults(&access).await })?;
        let summary = list
            .vaults
            .into_iter()
            .find(|v| v.id == vault)
            .ok_or_else(HaloError::not_found)?;
        let grant = summary.grant.wrapped_vk.into_bytes();
        let user = self.shared.user_id();
        let vk = self
            .shared
            .with_keys(|keys| open_vault_key(keys, vault, user, &grant))?
            .map_err(|_| {
                HaloError::new(
                    ErrorKind::WrongVaultKey,
                    "Your server key doesn't open this vault.",
                    false,
                )
            })?;
        // Until grants are signed (slice 3) a new device trusts the server's
        // grant. The cheap check: the key must open the vault's own records.
        let page = self.shared.call(|api, access| async move {
            api.changes(&access, vault, 0, MAX_CHANGES_LIMIT).await
        })?;
        if !first_page_opens(&vk, &page.records) {
            return Err(HaloError::new(
                ErrorKind::WrongVaultKey,
                "The server's key for this vault doesn't open its records.",
                false,
            ));
        }
        self.register(vault, vk, &grant, "Halo", false)
    }

    /// Unlocks one of this account's vaults with the key pair (offline too).
    /// Returns the vault key, which Swift may keep like any other vault's.
    pub fn unlock_vault(&self, entry_id: String) -> Result<KeyHandoff, HaloError> {
        let core = self.shared.registry()?.core(entry_id)?;
        // A copy, so no account lock is held while the core unlocks (its
        // outbox hook takes that lock).
        let keys = self.shared.keys_copy()?;
        core.unlock_with_grant(&keys)
    }
}

impl ServerAccount {
    /// Stops syncing without telling the server (as when the app quits).
    #[cfg(test)]
    pub(crate) fn sign_out_locally_for_tests(&self) {
        self.shared.stop();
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

    /// The vaults the driver is syncing (tests).
    #[cfg(test)]
    pub(crate) fn syncing_vaults(&self) -> Vec<Uuid> {
        lock(&self.shared.inner)
            .sync
            .as_ref()
            .map(|d| d.vaults())
            .unwrap_or_default()
    }

    /// Registers a vault, makes its core a server vault and starts syncing.
    fn register(
        &self,
        vault: Uuid,
        vk: VaultKey,
        grant: &[u8],
        name: &str,
        set_name: bool,
    ) -> Result<VaultEntry, HaloError> {
        let registry = self.shared.registry()?;
        let url = self.shared.url.to_string();
        let entry = registry.add_server_entry(vault, &url, &self.account_id(), name)?;
        let result = (|| {
            let core = registry.core(entry.id.clone())?;
            core.create_server_vault(vault, vk, grant, self.shared.user_id())?;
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
}

impl Accounts {
    pub(crate) fn get(&self, account_id: &str) -> Option<Arc<ServerAccount>> {
        self.map.get(account_id).cloned()
    }
}

impl VaultRegistry {
    fn account_from(
        self: &Arc<Self>,
        accounts: &mut Accounts,
        record: AccountRecord,
    ) -> Result<Arc<ServerAccount>, HaloError> {
        if let Some(a) = accounts.map.get(&record.account_id) {
            return Ok(a.clone());
        }
        let account = ServerAccount::new(self, record.clone(), self.server_timing())?;
        accounts.map.insert(record.account_id, account.clone());
        Ok(account)
    }
}

#[uniffi::export]
impl VaultRegistry {
    /// Every server account in `servers.json` (signed in or not).
    pub fn server_accounts(self: Arc<Self>) -> Result<Vec<Arc<ServerAccount>>, HaloError> {
        let records = read_accounts(self.root())?;
        let mut accounts = self.accounts()?;
        records
            .into_iter()
            .map(|r| self.account_from(&mut accounts, r))
            .collect()
    }

    pub fn server_account(
        self: Arc<Self>,
        account_id: String,
    ) -> Result<Arc<ServerAccount>, HaloError> {
        let record = read_accounts(self.root())?
            .into_iter()
            .find(|r| r.account_id == account_id)
            .ok_or_else(HaloError::not_found)?;
        let mut accounts = self.accounts()?;
        self.account_from(&mut accounts, record)
    }

    /// Signs in (registering this device) and starts syncing the account's
    /// vaults on this device. Signing in again to the same server and user
    /// (after `SignedOut`) reuses the account and its vaults; a device still
    /// signed in there is revoked on the server first. Another user on
    /// a server that already has an account is refused: sign that one out
    /// and remove it first.
    pub fn sign_in_to_server(
        self: Arc<Self>,
        request: ServerSignIn,
    ) -> Result<ServerSignedIn, HaloError> {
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
        let result = block_on(api.sign_in(&wire))?;
        wire.password.zeroize();
        let resp = result.map_err(|e| from_client(e, url.host()))?;
        let record = AccountRecord {
            account_id: resp.user_id.to_string(),
            url: url.to_string(),
            username: wire.username.clone(),
            user_id: resp.user_id,
            device_id: resp.device_id,
        };
        let existing = read_accounts(self.root())?;
        if let Some(other) = existing
            .iter()
            .find(|a| a.url == record.url && a.account_id != record.account_id)
        {
            // Don't leave a registered device behind.
            let _ = block_on(api.sign_out(&resp.access));
            return Err(HaloError::invalid(&format!(
                "This server already has an account on this Mac or iPhone ({}). Sign out of it and remove it first.",
                other.username
            )));
        }
        let account = {
            let mut accounts = self.accounts()?;
            self.account_from(&mut accounts, record.clone())?
        };
        lock(&account.shared.inner).record = record;
        account.save_record()?;
        let session = Arc::new(Session::signed_in(
            api,
            &resp,
            Arc::new(Sink {
                shared: Arc::downgrade(&account.shared),
            }),
        ));
        // The new session replaces the old one; the keys stay if unlocked. A
        // device still signed in is revoked on the server first (best effort),
        // so signing in again leaves no live device behind. Its sync stops
        // before that, so its own sign-out doesn't lock this account's vaults.
        let (old, driver) = {
            let mut inner = lock(&account.shared.inner);
            (inner.session.take(), inner.sync.take())
        };
        if let Some(driver) = driver {
            driver.stop();
        }
        if let Some(old) = old {
            account.shared.revoke_session(&old);
        }
        account.shared.start(session)?;
        Ok(ServerSignedIn {
            account,
            refresh_token: resp.refresh.clone(),
            has_key_pair: resp.has_keypair,
        })
    }

    /// Forgets an account that no vault uses any more. A signed-in device is
    /// revoked on the server first (best effort), so no live device is left
    /// behind.
    pub fn remove_server_account(&self, account_id: String) -> Result<(), HaloError> {
        if !self.server_entries(&account_id).is_empty() {
            return Err(HaloError::in_use(
                "Remove this server's vaults from this device first.".into(),
            ));
        }
        let account = self.accounts()?.map.remove(&account_id);
        if let Some(account) = account {
            account.shared.revoke_on_server();
            account.shared.stop();
        }
        let mut all = read_accounts(self.root())?;
        all.retain(|a| a.account_id != account_id);
        write_accounts(self.root(), &all)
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

        let again = h.sign_in(&mac);
        assert!(Arc::ptr_eq(&again.account, &a));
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

        a.lock_key_pair();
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
        assert!(a.sign_out());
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
        let again = mac.registry.clone().sign_in_to_server(form).unwrap();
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
        mac.registry.remove(entry.id.clone(), false).unwrap();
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
            .unwrap();
        let a = signed.account;
        a.set_listener(Some(mac.listener.clone()));
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Home".into()).unwrap();
        rt.block_on(server.stop());
        assert!(!a.sign_out(), "the server was gone");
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

    #[test]
    fn a_grant_that_doesnt_open_the_vaults_records_is_refused() {
        let h = Harness::new();
        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let entry = a.create_vault("Real".into()).unwrap();
        let core = mac.registry.core(entry.id.clone()).unwrap();
        core.create_folder(None, "Lab".into(), Position::End)
            .unwrap();
        // A second vault whose grant seals a different key, filled with the
        // first vault's records (what a hostile server could serve).
        let rows = core
            .with_unlocked(|repo, _, _, _| {
                repo.store().all_records().map_err(HaloError::from_store)
            })
            .unwrap();
        let forged = Uuid::new_v4();
        let public = a.shared.keys_public().unwrap();
        let (user, other_vk) = (a.shared.user_id(), VaultKey::generate());
        let grant = seal_vault_key(&public, forged, user, &other_vk).unwrap();
        let request = create_vault_request(
            &a.shared.keys_copy().unwrap(),
            user,
            forged,
            &other_vk,
            grant,
        )
        .unwrap();
        a.shared
            .call(|api, access| {
                let request = request.clone();
                async move { api.create_vault(&access, &request).await }
            })
            .unwrap();
        let push = halo_server_api::PushRequest {
            records: rows
                .iter()
                .map(|r| halo_server_api::RecordIn {
                    id: r.id.to_string(),
                    rtype: r.rtype.clone(),
                    schema: r.schema,
                    base_seq: 0,
                    envelope: Blob(r.envelope.clone()),
                    deleted: false,
                    key_id: 1,
                })
                .collect(),
        };
        a.shared
            .call(|api, access| {
                let push = push.clone();
                async move { api.push(&access, forged, &push).await }
            })
            .unwrap();
        let b = h.sign_in(&phone).account;
        b.unlock_key_pair("pw".into()).unwrap();
        assert_eq!(
            kind(b.attach_vault(forged.to_string())),
            ErrorKind::WrongVaultKey
        );
        assert!(phone.registry.vaults().is_empty());
        // The real one attaches.
        assert!(b.attach_vault(entry.id).is_ok());
    }
}

#[cfg(test)]
mod swift_api_record {
    /// The Swift API record S4 builds on names every server call.
    #[test]
    fn the_record_lists_every_server_call() {
        let record = include_str!(
            "../../../docs/superpowers/plans/2026-11-08-halo-ffi-server-swift-api.txt"
        );
        for name in [
            "func attachVault(vaultId: String)",
            "func changePassphrase(old: String, new: String)",
            "func changePassword(current: String, new: String, totp: String)",
            "func createVault(name: String)",
            "func info()",
            "func listVaults()",
            "func resume(refreshToken: String, privateKey: Data?)",
            "func setListener(listener: ServerAccountListener?)",
            "func setupKeyPair(passphrase: String)",
            "func signOut()  -> Bool",
            "func renameDevice(name: String)",
            "func lockKeyPair()",
            "func pendingMoves()  -> [String]",
            "case error(message: String",
            "func status()",
            "func syncNow()",
            "func unlockKeyPair(passphrase: String)",
            "func unlockKeyPairWithRecovery(code: String)",
            "func unlockVault(entryId: String)",
            "func vaultStatus(entryId: String)",
            "func convertMovedVault(entryId: String)",
            "func finishMoveToServer(entryId: String)",
            "func moveVaultToServer(entryId: String)",
            "func saveRefreshToken(accountId: String, token: String)",
            "func signInToServer(request: ServerSignIn)",
            "func serverAccounts()",
            "func removeServerAccount(accountId: String)",
            "func hasIcloudCopy()",
            "func forgetIcloudCopy()",
            "func movedTo()",
            "public func serverInviteInfo(url: String, token: String)",
            "case server(url: String, accountId: String",
            "case keyPairExists",
        ] {
            assert!(record.contains(name), "missing {name}");
        }
    }
}

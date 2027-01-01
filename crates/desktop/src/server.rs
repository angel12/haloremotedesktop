//! Halo server accounts: signing in, the account's key pair (which opens its
//! vaults), its vaults, and sync status. The core does the syncing; this module
//! keeps the account's secrets in the keyring and shows what's going on.
//!
//! The refresh token is kept whenever the keyring is there, so the device stays
//! signed in: it decrypts nothing. The key pair's private bytes open every vault
//! of the account, so they're kept only while "Remember vault keys" is on, like
//! a vault key.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use halo_ffi::{
    AccountSource, ChangeSet, CoreListener, RecoveryRequestState, ServerAccount, ServerAccountInfo,
    ServerAccountListener, ServerSignIn, ServerSignInOutcome, ServerSignedIn, ServerStatus,
    ServerTotpEnrolment, ServerVaultInfo, TotpEnrolmentInfo, TrustProblem, VaultEntry, VaultKind,
    VaultRegistry,
};
use iced::futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use iced::futures::{Stream, StreamExt};
use iced::widget::{button, column, container, row, text};
use iced::{Element, Fill, Font, Task};
use zeroize::Zeroize;

use crate::keys::{self, KeyStore};
use crate::recovery::Section;
use crate::ui::{self, Icon};
use crate::worker::blocking;

/// Something the core reported from one of its threads. Vaults are named by
/// their registry entry id, accounts by their account id.
#[derive(Debug, Clone)]
pub enum Event {
    /// An account's `status()` or `info()` may have changed.
    Status(String),
    /// A server vault was deleted on the server, or access to it removed.
    VaultGone(String),
    /// A vault's contents changed (sync pulled edits, or another window).
    VaultChanged(String),
    /// Something to tell the user, about a vault or the account.
    Notice {
        vault: Option<String>,
        message: String,
    },
    /// A shared vault's members, roles, scopes or group rules may have
    /// changed: reload them, and the vault's access.
    MembersChanged(String),
    /// A key rotation this device runs staged `done` of `total` records
    /// (`total` is 0 until counted; `done == total` just before it commits).
    Rotation {
        vault: String,
        done: u32,
        total: u32,
    },
    /// This device is adding people the vault's group rules admit: `adding`
    /// still to do, 0 once the pass is done.
    GroupGrants { vault: String, adding: u32 },
    /// Members whose keys an admin reset wait for a Manager: reload
    /// `pending_recovers`.
    PendingRecovers(String),
    /// A Manager's open found the server's recovery key changed to one this
    /// device can't confirm. `fingerprint` is the one to compare and trust.
    RecoveryKeyChanged { vault: String, fingerprint: String },
    /// This device turned admin recovery on for the vault by itself.
    RecoveryTurnedOn(String),
    /// The number of open recovery requests changed.
    RecoveryRequests { account: String },
    /// The number of admins waiting for the Recovery Key changed.
    RecoveryHolders { account: String },
    /// The user's own recovery request reached `state`.
    RecoveryRequest {
        account: String,
        state: RecoveryRequestState,
    },
    /// A recovery pass over the account's vaults finished `done` of `total`.
    RecoveryProgress {
        account: String,
        done: u32,
        total: u32,
    },
}

/// Carries [`Event`]s from the core's threads to the app.
#[derive(Clone)]
pub struct Events {
    tx: UnboundedSender<Event>,
    rx: Arc<Mutex<Option<UnboundedReceiver<Event>>>>,
}

impl Default for Events {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            tx,
            rx: Arc::new(Mutex::new(Some(rx))),
        }
    }
}

impl std::hash::Hash for Events {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        "halo-core-events".hash(state);
    }
}

impl Events {
    /// The events, once: the subscription takes the receiver.
    pub fn stream(events: &Events) -> impl Stream<Item = Event> + use<> {
        let rx = events
            .rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        iced::futures::stream::iter(rx).flatten()
    }

    /// A listener that reports `vault`'s changes.
    pub fn core_listener(&self, vault: String) -> Arc<dyn CoreListener> {
        Arc::new(VaultWatch {
            vault,
            tx: self.tx.clone(),
        })
    }

    fn account_listener(&self, account: String, keyring: bool) -> Arc<AccountWatch> {
        Arc::new(AccountWatch {
            account,
            tx: self.tx.clone(),
            saving: AtomicBool::new(keyring),
        })
    }
}

struct VaultWatch {
    vault: String,
    tx: UnboundedSender<Event>,
}

impl CoreListener for VaultWatch {
    fn changed(&self, _change: ChangeSet) {
        let _ = self
            .tx
            .unbounded_send(Event::VaultChanged(self.vault.clone()));
    }
}

struct AccountWatch {
    /// The account's id, for the account-wide events.
    account: String,
    tx: UnboundedSender<Event>,
    /// Off once signed out, so a rotation racing the sign-out can't put the
    /// token back; off too without a keyring.
    saving: AtomicBool,
}

impl ServerAccountListener for AccountWatch {
    fn save_refresh_token(&self, account_id: String, _device_id: String, token: String) -> bool {
        if !self.saving.load(Ordering::SeqCst) {
            // Nowhere to keep it: the session still works until Halo quits.
            return true;
        }
        let mut token = token;
        let saved =
            KeyStore::System.save_item(&keys::server_refresh(&account_id), token.as_bytes());
        token.zeroize();
        saved.is_ok()
    }

    fn status_changed(&self, account_id: String) {
        let _ = self.tx.unbounded_send(Event::Status(account_id));
    }

    fn vault_status_changed(&self, entry_id: String) {
        let _ = self.tx.unbounded_send(Event::VaultChanged(entry_id));
    }

    fn vault_gone(&self, entry_id: String) {
        let _ = self.tx.unbounded_send(Event::VaultGone(entry_id));
    }

    // Shared vaults and recovery: the Members and Recovery screens reload on
    // these; what the user has to know also becomes a notice (the Mac app's
    // wording).

    fn members_changed(&self, entry_id: String) {
        self.send(Event::MembersChanged(entry_id));
    }

    fn rotation_progress(&self, entry_id: String, done: u32, total: u32) {
        self.send(Event::Rotation {
            vault: entry_id,
            done,
            total,
        });
    }

    fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem) {
        self.notice(Some(entry_id), trust_problem(&problem));
    }

    fn record_forbidden(&self, entry_id: String, _record_id: String) {
        self.send(Event::VaultChanged(entry_id.clone()));
        self.notice(
            Some(entry_id),
            "You no longer have permission to edit this. Your change was undone; ask a Manager \
             if you need to edit here."
                .into(),
        );
    }

    fn members_removed_by_admin(&self, entry_id: String, usernames: Vec<String>) {
        self.send(Event::MembersChanged(entry_id.clone()));
        let message = format!(
            "{} removed by the server administrator. Halo signed the removal and changed the \
             vault's keys.",
            people(&usernames, "was", "were")
        );
        self.notice(Some(entry_id), message);
    }

    fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>) {
        self.send(Event::MembersChanged(entry_id.clone()));
        self.notice(
            Some(entry_id),
            format!(
                "An administrator removed the group rules for {}.",
                group_names.join(", ")
            ),
        );
    }

    fn group_grants_progress(&self, entry_id: String, adding: u32) {
        self.send(Event::GroupGrants {
            vault: entry_id,
            adding,
        });
    }

    fn group_grant_refused(&self, entry_id: String, username: String, reason: String) {
        self.send(Event::MembersChanged(entry_id.clone()));
        let message = if username.is_empty() {
            reason
        } else {
            format!("{username}: {reason}")
        };
        self.notice(Some(entry_id), message);
    }

    fn members_left_groups(&self, entry_id: String, usernames: Vec<String>) {
        self.send(Event::MembersChanged(entry_id.clone()));
        let verb = if usernames.len() == 1 { "has" } else { "have" };
        self.notice(
            Some(entry_id),
            format!(
                "{} no longer {verb} access through their groups.",
                usernames.join(", ")
            ),
        );
    }

    fn recovery_requests_changed(&self, _count: u32) {
        self.send(Event::RecoveryRequests {
            account: self.account.clone(),
        });
    }

    fn recovery_holders_changed(&self, _count: u32) {
        self.send(Event::RecoveryHolders {
            account: self.account.clone(),
        });
    }

    fn pending_recovers_changed(&self, entry_id: String) {
        self.send(Event::PendingRecovers(entry_id));
    }

    fn recovery_request_changed(&self, state: RecoveryRequestState) {
        self.send(Event::RecoveryRequest {
            account: self.account.clone(),
            state,
        });
    }

    fn recovery_turned_on(&self, entry_id: String) {
        self.send(Event::RecoveryTurnedOn(entry_id));
    }

    fn recovery_key_changed(&self, entry_id: String, fingerprint: String) {
        self.send(Event::RecoveryKeyChanged {
            vault: entry_id,
            fingerprint,
        });
    }

    fn recovery_progress(&self, done: u32, total: u32) {
        self.send(Event::RecoveryProgress {
            account: self.account.clone(),
            done,
            total,
        });
    }

    fn recovery_regrant_refused(&self, vault_id: String, message: String) {
        // A server vault id: this device may not have the vault.
        let _ = vault_id;
        self.notice(
            None,
            format!("Couldn't recover a member's access to a vault: {message}"),
        );
    }
}

impl AccountWatch {
    fn send(&self, event: Event) {
        let _ = self.tx.unbounded_send(event);
    }

    fn notice(&self, vault: Option<String>, message: String) {
        self.send(Event::Notice { vault, message });
    }
}

/// The blocking notice for a vault whose member list or keys failed a check
/// (also what opening it says, in the error's own words).
pub fn trust_problem(problem: &TrustProblem) -> String {
    match problem {
        TrustProblem::KeyChanged { username } => format!(
            "{username}'s key changed. Halo stopped following this vault's members until it's \
             dealt with: compare fingerprints with {username}, or a Manager removes them."
        ),
        TrustProblem::LogMismatch => "The server's member list was rolled back, changed or isn't \
             validly signed. Halo keeps the vault as it was; ask your server's admin."
            .into(),
        TrustProblem::KeysMismatch => "The keys the server holds don't match the signed member \
             list. Halo keeps the vault as it was; ask your server's admin."
            .into(),
    }
}

/// "ana was", "ana and bo were", "ana, bo and cy were".
fn people(names: &[String], one: &str, many: &str) -> String {
    match names {
        [] => format!("Someone {one}"),
        [name] => format!("{name} {one}"),
        [rest @ .., last] => format!("{} and {last} {many}", rest.join(", ")),
    }
}

/// One server account and what the app shows of it.
#[derive(Clone)]
pub struct Server {
    pub account: Arc<ServerAccount>,
    pub info: ServerAccountInfo,
    pub status: ServerStatus,
    watch: Arc<AccountWatch>,
}

impl Server {
    pub fn listen(account: Arc<ServerAccount>, events: &Events) -> Self {
        let info = account.info();
        let watch = events.account_listener(info.account_id.clone(), KeyStore::available());
        account.set_listener(Some(watch.clone()));
        Self {
            info,
            status: account.status(),
            account,
            watch,
        }
    }

    pub fn refresh(&mut self) {
        self.info = self.account.info();
        self.status = self.account.status();
    }

    pub fn id(&self) -> &str {
        &self.info.account_id
    }

    /// Whether it needs signing in again before it can sync or unlock.
    pub fn signed_out(&self) -> bool {
        matches!(self.status, ServerStatus::SignedOut)
    }
}

/// How sync is going, in a few words for the sidebar.
pub fn status_label(status: &ServerStatus) -> String {
    match status {
        ServerStatus::Synced => String::new(),
        ServerStatus::Syncing => "syncing".into(),
        ServerStatus::Offline { host } => format!("can't reach {host}"),
        ServerStatus::DirectoryUnavailable { host } => format!("{host} can't reach its directory"),
        ServerStatus::SignedOut => "sign in again".into(),
        ServerStatus::UpdateRequired => "update Halo".into(),
        ServerStatus::Error { message } => message.clone(),
    }
}

/// This computer's name for the server's device list.
fn device_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "Linux computer".into())
}

fn platform() -> String {
    if cfg!(windows) { "Windows" } else { "Linux" }.into()
}

/// Opens every account at launch: reconnects with its saved refresh token,
/// unlocks its key pair from a saved private key (`keys`), and then opens its
/// locked vaults. Runs off the UI thread (it can touch the network).
pub fn resume_all(
    registry: &Arc<VaultRegistry>,
    events: &Events,
    keys: KeyStore,
) -> (Vec<Server>, Vec<String>) {
    let mut notices = Vec::new();
    let keyring = KeyStore::available();
    let accounts = registry.clone().server_accounts().unwrap_or_default();
    let servers = accounts
        .into_iter()
        .map(|account| {
            let id = account.info().account_id;
            let watch = events.account_listener(id.clone(), keyring);
            account.set_listener(Some(watch.clone()));
            let token = if keyring {
                KeyStore::System
                    .load_item(&keys::server_refresh(&id))
                    .ok()
                    .flatten()
            } else {
                None
            };
            let private = keys.load_item(&keys::server_key(&id)).ok().flatten();
            let token = token
                .map(|t| String::from_utf8_lossy(&t).into_owned())
                .unwrap_or_default();
            if let Err(e) = account.resume(token, private.map(|k| k.to_vec())) {
                notices.push(e.to_string());
            }
            let mut server = Server {
                info: account.info(),
                status: account.status(),
                account,
                watch,
            };
            if server.info.key_pair_unlocked {
                open_vaults(registry, &server.account);
            }
            server.refresh();
            server
        })
        .collect();
    (servers, notices)
}

/// The registry entries that sync with `account_id`.
pub fn entries_of<'a>(entries: &'a [VaultEntry], account_id: &str) -> Vec<&'a VaultEntry> {
    entries
        .iter()
        .filter(|e| matches!(&e.kind, VaultKind::Server { account_id: a, .. } if a == account_id))
        .collect()
}

/// Opens the account's locked vaults from their grants (the key pair is unlocked).
pub fn open_vaults(registry: &VaultRegistry, account: &ServerAccount) -> Vec<String> {
    let id = account.info().account_id;
    let mut errors = Vec::new();
    for entry in entries_of(&registry.vaults(), &id) {
        let locked = registry
            .core(entry.id.clone())
            .is_ok_and(|c| c.state() == halo_ffi::VaultState::Locked);
        if locked {
            match account.unlock_vault(entry.id.clone()) {
                Ok(mut key) => {
                    key.zeroize();
                    if let Ok(core) = registry.core(entry.id.clone()) {
                        let _ = core.snapshot_if_due();
                    }
                }
                Err(e) => errors.push(format!("{}: {e}", entry.name)),
            }
        }
    }
    errors
}

/// Unlocks the account's key pair with its passphrase (or Recovery Key), keeps
/// the private bytes if keys are remembered, and opens its vaults.
pub fn unlock_key_pair(
    registry: &VaultRegistry,
    account: &ServerAccount,
    keys: KeyStore,
    secret: String,
    recovery: bool,
) -> Result<Option<String>, String> {
    let mut handoff = if recovery {
        account.unlock_key_pair_with_recovery(secret)
    } else {
        account.unlock_key_pair(secret)
    }
    .map_err(|e| e.to_string())?;
    let id = account.info().account_id;
    let saved = keys.save_item(&keys::server_key(&id), &handoff.bytes);
    handoff.zeroize();
    let errors = open_vaults(registry, account);
    if let Some(e) = errors.into_iter().next() {
        return Err(e);
    }
    Ok(saved.err())
}

/// Where signing in got to.
#[derive(Debug, Clone)]
pub enum SignInStep {
    /// The account, and whether it already has a key pair.
    SignedIn(Arc<ServerAccount>, bool),
    /// The server wants the authenticator code.
    TotpRequired,
    /// A directory account's first sign-in: set up an authenticator.
    Enrol(TotpEnrolmentInfo),
}

/// Signs in, keeping the refresh token in the keyring when there is one.
pub fn sign_in(
    registry: Arc<VaultRegistry>,
    request: ServerSignIn,
    keyring: bool,
) -> Result<SignInStep, String> {
    match registry
        .sign_in_to_server(request)
        .map_err(|e| e.to_string())?
    {
        ServerSignInOutcome::SignedIn { signed_in } => Ok(signed_in_step(signed_in, keyring)),
        ServerSignInOutcome::TotpRequired => Ok(SignInStep::TotpRequired),
        ServerSignInOutcome::TotpEnrolment { info } => Ok(SignInStep::Enrol(info)),
    }
}

/// Confirms a directory account's first authenticator code, which signs in.
pub fn enrol(
    registry: Arc<VaultRegistry>,
    request: ServerTotpEnrolment,
    keyring: bool,
) -> Result<SignInStep, String> {
    let signed_in = registry
        .enrol_totp_on_server(request)
        .map_err(|e| e.to_string())?;
    Ok(signed_in_step(signed_in, keyring))
}

fn signed_in_step(signed_in: ServerSignedIn, keyring: bool) -> SignInStep {
    let mut token = signed_in.refresh_token;
    if keyring {
        let id = signed_in.account.info().account_id;
        let _ = KeyStore::System.save_item(&keys::server_refresh(&id), token.as_bytes());
    }
    token.zeroize();
    SignInStep::SignedIn(signed_in.account, signed_in.has_key_pair)
}

/// Sets up a new account's key pair with `passphrase`; returns its Recovery Key
/// and why the private key wasn't remembered, if it wasn't.
pub fn set_up_key_pair(
    account: &ServerAccount,
    keys: KeyStore,
    passphrase: String,
) -> Result<(String, Option<String>), String> {
    let mut setup = account
        .setup_key_pair(passphrase)
        .map_err(|e| e.to_string())?;
    let id = account.info().account_id;
    let saved = keys.save_item(&keys::server_key(&id), &setup.private_key.bytes);
    setup.private_key.zeroize();
    Ok((setup.recovery_code.clone(), saved.err()))
}

enum Mode {
    SignIn {
        url: String,
        username: String,
        password: String,
        totp: String,
    },
    /// A directory account's first sign-in: add Halo to an authenticator app
    /// and give its first code.
    Enrol {
        url: String,
        info: TotpEnrolmentInfo,
        /// `info.otpauth_uri` as a QR code, for a phone's authenticator app.
        qr: Option<iced::widget::qr_code::Data>,
        code: String,
    },
    /// The key pair: set it up (a new account) or unlock it.
    KeyPair {
        setup: bool,
        passphrase: String,
        confirm: String,
        recovery: bool,
    },
    RecoveryKey(String),
    Account {
        vaults: Option<Vec<ServerVaultInfo>>,
        new_vault: String,
    },
    ChangePassphrase {
        old: String,
        new: String,
        confirm: String,
    },
    /// A new Halo passphrase without the old one (the key pair is unlocked).
    SetNewPassphrase {
        new: String,
        confirm: String,
    },
    /// The password that signs in to the server (a Halo account, not a
    /// directory one).
    ChangePassword {
        current: String,
        new: String,
        confirm: String,
        code: String,
    },
    ConfirmSignOut,
}

impl Drop for Mode {
    fn drop(&mut self) {
        match self {
            Mode::SignIn { password, .. } => password.zeroize(),
            Mode::Enrol { info, .. } => {
                info.token.zeroize();
                info.secret_base32.zeroize();
                info.otpauth_uri.zeroize();
            }
            Mode::KeyPair {
                passphrase,
                confirm,
                ..
            } => {
                passphrase.zeroize();
                confirm.zeroize();
            }
            Mode::RecoveryKey(code) => code.zeroize(),
            Mode::ChangePassphrase { old, new, confirm } => {
                old.zeroize();
                new.zeroize();
                confirm.zeroize();
            }
            Mode::SetNewPassphrase { new, confirm } => {
                new.zeroize();
                confirm.zeroize();
            }
            Mode::ChangePassword {
                current,
                new,
                confirm,
                ..
            } => {
                current.zeroize();
                new.zeroize();
                confirm.zeroize();
            }
            _ => {}
        }
    }
}

/// Signing in to a server, or one account's page.
pub struct ServerPane {
    registry: Arc<VaultRegistry>,
    events: Events,
    keys: KeyStore,
    /// The account, once signed in.
    pub account: Option<String>,
    server: Option<(Arc<ServerAccount>, ServerAccountInfo, ServerStatus)>,
    /// The account's listener, to stop it saving tokens on sign-out.
    watch: Option<Arc<AccountWatch>>,
    mode: Mode,
    busy: bool,
    list_generation: u64,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ServerMessage {
    Field(usize, String),
    Recovery(bool),
    Submit,
    SignedIn(Result<SignInStep, String>),
    KeyPairDone(Result<Option<String>, String>),
    /// The key pair was set up: its Recovery Key, and why the private key
    /// wasn't remembered, if it wasn't.
    KeyPairSetUp(Result<(String, Option<String>), String>),
    VaultsListed(u64, Result<Vec<ServerVaultInfo>, String>),
    Attach(String),
    CreateVault,
    VaultAdded(Result<VaultEntry, String>),
    SyncNow,
    ChangePassphrase,
    SetNewPassphrase,
    ChangePassword,
    NewRecoveryKey,
    RecoveryKeyMade(Result<String, String>),
    /// Recovery, Account Activity, or asking for recovery.
    OpenRecovery(Section),
    Done(Result<(), String>),
    SignOut,
    ConfirmSignOut,
    SignedOut {
        account: String,
        revoked: bool,
    },
    Remove,
    Copy(String),
    Back,
    Close,
}

pub enum Outcome {
    Stay,
    /// Signed in: the app adds this account (`Server`) to its list.
    SignedIn(Server),
    /// The account's vaults changed (added here, or unlocked).
    VaultsChanged,
    SignedOut {
        account: String,
        revoked: bool,
    },
    Removed(String),
    /// The account's (its id) recovery or activity page.
    OpenRecovery(String, Section),
    Close,
}

impl ServerPane {
    /// Signing in to a new server.
    pub fn sign_in(registry: Arc<VaultRegistry>, events: Events, keys: KeyStore) -> Self {
        Self {
            registry,
            events,
            keys,
            account: None,
            server: None,
            watch: None,
            mode: Mode::SignIn {
                url: String::new(),
                username: String::new(),
                password: String::new(),
                totp: String::new(),
            },
            busy: false,
            list_generation: 0,
            error: None,
        }
    }

    /// An account's page; signing in again if it's signed out.
    pub fn open(
        registry: Arc<VaultRegistry>,
        events: Events,
        keys: KeyStore,
        server: &Server,
    ) -> (Self, Task<ServerMessage>) {
        let mut pane = Self::sign_in(registry, events, keys);
        pane.account = Some(server.id().to_owned());
        pane.watch = Some(server.watch.clone());
        pane.server = Some((
            server.account.clone(),
            server.info.clone(),
            server.status.clone(),
        ));
        if server.signed_out() {
            pane.mode = Mode::SignIn {
                url: server.info.url.clone(),
                username: server.info.username.clone(),
                password: String::new(),
                totp: String::new(),
            };
            return (pane, Task::none());
        }
        let task = pane.show_account();
        (pane, task)
    }

    pub fn take_recovery_key(&mut self) -> Option<(String, String)> {
        let Mode::RecoveryKey(code) = &mut self.mode else {
            return None;
        };
        Some((self.account.clone()?, std::mem::take(code)))
    }

    fn account(&self) -> Option<&Arc<ServerAccount>> {
        self.server.as_ref().map(|s| &s.0)
    }

    fn show_account(&mut self) -> Task<ServerMessage> {
        let Some(account) = self.account().cloned() else {
            return Task::none();
        };
        self.list_generation += 1;
        let generation = self.list_generation;
        let info = account.info();
        self.server = Some((account.clone(), info.clone(), account.status()));
        if !info.key_pair_unlocked {
            self.mode = Mode::KeyPair {
                setup: false,
                passphrase: String::new(),
                confirm: String::new(),
                recovery: false,
            };
            return Task::none();
        }
        self.mode = Mode::Account {
            vaults: None,
            new_vault: String::new(),
        };
        Task::perform(
            blocking(move || account.list_vaults().map_err(|e| e.to_string())),
            move |list| ServerMessage::VaultsListed(generation, list),
        )
    }

    fn slow<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
        done: fn(T) -> ServerMessage,
    ) -> Task<ServerMessage> {
        self.busy = true;
        self.error = None;
        Task::perform(blocking(work), done)
    }

    pub fn update(&mut self, message: ServerMessage) -> (Task<ServerMessage>, Outcome) {
        let mut outcome = Outcome::Stay;
        let task = match message {
            ServerMessage::Field(i, value) => {
                let slot = match (&mut self.mode, i) {
                    (Mode::SignIn { url, .. }, 0) => url,
                    (Mode::SignIn { username, .. }, 1) => username,
                    (Mode::SignIn { password, .. }, 2) => password,
                    (Mode::SignIn { totp, .. }, _) => totp,
                    (Mode::Enrol { code, .. }, _) => code,
                    (Mode::KeyPair { passphrase, .. }, 0) => passphrase,
                    (Mode::KeyPair { confirm, .. }, _) => confirm,
                    (Mode::Account { new_vault, .. }, _) => new_vault,
                    (Mode::ChangePassphrase { old, .. }, 0) => old,
                    (Mode::ChangePassphrase { new, .. }, 1) => new,
                    (Mode::ChangePassphrase { confirm, .. }, _) => confirm,
                    (Mode::SetNewPassphrase { new, .. }, 0) => new,
                    (Mode::SetNewPassphrase { confirm, .. }, _) => confirm,
                    (Mode::ChangePassword { current, .. }, 0) => current,
                    (Mode::ChangePassword { new, .. }, 1) => new,
                    (Mode::ChangePassword { confirm, .. }, 2) => confirm,
                    (Mode::ChangePassword { code, .. }, _) => code,
                    _ => return (Task::none(), Outcome::Stay),
                };
                *slot = value;
                Task::none()
            }
            ServerMessage::Recovery(on) => {
                if let Mode::KeyPair {
                    recovery,
                    passphrase,
                    ..
                } = &mut self.mode
                {
                    *recovery = on;
                    passphrase.zeroize();
                }
                Task::none()
            }
            ServerMessage::Submit
            | ServerMessage::CreateVault
            | ServerMessage::Attach(_)
            | ServerMessage::Back
            | ServerMessage::Close
            | ServerMessage::OpenRecovery(_)
            | ServerMessage::ChangePassphrase
            | ServerMessage::SetNewPassphrase
            | ServerMessage::ChangePassword
            | ServerMessage::NewRecoveryKey
            | ServerMessage::SignOut
            | ServerMessage::ConfirmSignOut
            | ServerMessage::Remove
                if self.busy =>
            {
                Task::none()
            }
            ServerMessage::Submit => self.submit(),
            ServerMessage::SignedIn(result) => {
                self.busy = false;
                match result {
                    Ok(SignInStep::TotpRequired) => {
                        self.error = Some("Enter the code from your authenticator app.".into());
                    }
                    Ok(SignInStep::Enrol(info)) => {
                        let url = match &self.mode {
                            Mode::SignIn { url, .. } => url.trim().to_owned(),
                            _ => String::new(),
                        };
                        let qr = iced::widget::qr_code::Data::new(&info.otpauth_uri).ok();
                        self.mode = Mode::Enrol {
                            url,
                            info,
                            qr,
                            code: String::new(),
                        };
                    }
                    Ok(SignInStep::SignedIn(account, has_key_pair)) => {
                        let server = Server::listen(account.clone(), &self.events);
                        self.account = Some(server.id().to_owned());
                        self.watch = Some(server.watch.clone());
                        self.server = Some((account, server.info.clone(), server.status.clone()));
                        outcome = Outcome::SignedIn(server);
                        if has_key_pair
                            && self.server.as_ref().is_some_and(|s| s.1.key_pair_unlocked)
                        {
                            // Signed in again with the key pair still unlocked.
                            return (self.show_account(), outcome);
                        }
                        self.mode = Mode::KeyPair {
                            setup: !has_key_pair,
                            passphrase: String::new(),
                            confirm: String::new(),
                            recovery: false,
                        };
                    }
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::KeyPairDone(result) => {
                self.busy = false;
                match result {
                    Ok(note) => {
                        self.error = note.map(|e| {
                            format!("The key isn't remembered here ({e}): Halo will ask again.")
                        });
                        outcome = Outcome::VaultsChanged;
                        if matches!(self.mode, Mode::RecoveryKey(_)) {
                            return (Task::none(), outcome);
                        }
                        return (self.show_account(), outcome);
                    }
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::KeyPairSetUp(result) => {
                self.busy = false;
                match result {
                    Ok((code, note)) => {
                        self.error = note.map(|e| {
                            format!("The key isn't remembered here ({e}): Halo will ask again.")
                        });
                        self.mode = Mode::RecoveryKey(code);
                        outcome = Outcome::VaultsChanged;
                    }
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::VaultsListed(generation, result) => {
                if generation != self.list_generation || !matches!(self.mode, Mode::Account { .. })
                {
                    return (Task::none(), Outcome::Stay);
                }
                match (&mut self.mode, result) {
                    (Mode::Account { vaults, .. }, Ok(list)) => *vaults = Some(list),
                    (_, Err(e)) => self.error = Some(e),
                    _ => {}
                }
                Task::none()
            }
            ServerMessage::Attach(vault_id) => {
                let Some(account) = self.account().cloned() else {
                    return (Task::none(), Outcome::Stay);
                };
                self.slow(
                    move || account.attach_vault(vault_id).map_err(|e| e.to_string()),
                    ServerMessage::VaultAdded,
                )
            }
            ServerMessage::CreateVault => {
                let (Some(account), Mode::Account { new_vault, .. }) =
                    (self.account().cloned(), &self.mode)
                else {
                    return (Task::none(), Outcome::Stay);
                };
                let name = new_vault.trim().to_owned();
                if name.is_empty() {
                    self.error = Some("Enter a name for the vault.".into());
                    return (Task::none(), Outcome::Stay);
                }
                self.slow(
                    move || account.create_vault(name).map_err(|e| e.to_string()),
                    ServerMessage::VaultAdded,
                )
            }
            ServerMessage::VaultAdded(result) => {
                self.busy = false;
                match result {
                    Ok(_) => {
                        outcome = Outcome::VaultsChanged;
                        return (self.show_account(), outcome);
                    }
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::SyncNow => {
                if let Some(a) = self.account() {
                    a.sync_now();
                }
                Task::none()
            }
            ServerMessage::ChangePassphrase => {
                self.error = None;
                self.mode = Mode::ChangePassphrase {
                    old: String::new(),
                    new: String::new(),
                    confirm: String::new(),
                };
                Task::none()
            }
            ServerMessage::SetNewPassphrase => {
                self.error = None;
                self.mode = Mode::SetNewPassphrase {
                    new: String::new(),
                    confirm: String::new(),
                };
                Task::none()
            }
            ServerMessage::ChangePassword => {
                self.error = None;
                self.mode = Mode::ChangePassword {
                    current: String::new(),
                    new: String::new(),
                    confirm: String::new(),
                    code: String::new(),
                };
                Task::none()
            }
            ServerMessage::NewRecoveryKey => {
                let Some(account) = self.account().cloned() else {
                    return (Task::none(), Outcome::Stay);
                };
                self.slow(
                    move || account.new_recovery_key().map_err(|e| e.to_string()),
                    ServerMessage::RecoveryKeyMade,
                )
            }
            ServerMessage::RecoveryKeyMade(result) => {
                self.busy = false;
                match result {
                    Ok(code) => self.mode = Mode::RecoveryKey(code),
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::OpenRecovery(section) => {
                if let Some(id) = self.account.clone() {
                    outcome = Outcome::OpenRecovery(id, section);
                }
                Task::none()
            }
            ServerMessage::Done(result) => {
                self.busy = false;
                match result {
                    Ok(()) => return (self.show_account(), Outcome::Stay),
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            ServerMessage::SignOut => {
                self.mode = Mode::ConfirmSignOut;
                Task::none()
            }
            ServerMessage::ConfirmSignOut => {
                let Some(account) = self.account().cloned() else {
                    return (Task::none(), Outcome::Stay);
                };
                if !matches!(self.mode, Mode::ConfirmSignOut) {
                    return (Task::none(), Outcome::Stay);
                }
                if let Some(watch) = &self.watch {
                    watch.saving.store(false, Ordering::SeqCst);
                }
                self.slow(
                    move || {
                        let id = account.info().account_id;
                        let revoked = account.sign_out();
                        let _ = KeyStore::delete_item(&keys::server_refresh(&id));
                        let _ = KeyStore::delete_item(&keys::server_key(&id));
                        (id, revoked)
                    },
                    |(account, revoked)| ServerMessage::SignedOut { account, revoked },
                )
            }
            ServerMessage::SignedOut { account, revoked } => {
                return (Task::none(), Outcome::SignedOut { account, revoked });
            }
            ServerMessage::Remove => {
                let Some(id) = self.account.clone() else {
                    return (Task::none(), Outcome::Stay);
                };
                match self.registry.remove_server_account(id.clone()) {
                    Ok(()) => {
                        let _ = KeyStore::delete_item(&keys::server_refresh(&id));
                        let _ = KeyStore::delete_item(&keys::server_key(&id));
                        return (Task::none(), Outcome::Removed(id));
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
                Task::none()
            }
            ServerMessage::Copy(s) => iced::clipboard::write(s),
            ServerMessage::Back => self.show_account(),
            ServerMessage::Close => return (Task::none(), Outcome::Close),
        };
        (task, outcome)
    }

    fn submit(&mut self) -> Task<ServerMessage> {
        match &self.mode {
            Mode::SignIn {
                url,
                username,
                password,
                totp,
            } => {
                let request = ServerSignIn {
                    url: url.trim().to_owned(),
                    username: username.trim().to_owned(),
                    password: password.clone(),
                    totp: totp.trim().to_owned(),
                    device_name: device_name(),
                    platform: platform(),
                };
                let registry = self.registry.clone();
                let keyring = KeyStore::available();
                self.slow(
                    move || sign_in(registry, request, keyring),
                    ServerMessage::SignedIn,
                )
            }
            Mode::Enrol {
                url, info, code, ..
            } => {
                let request = ServerTotpEnrolment {
                    url: url.clone(),
                    token: info.token.clone(),
                    totp: code.trim().to_owned(),
                    device_name: device_name(),
                    platform: platform(),
                };
                let registry = self.registry.clone();
                let keyring = KeyStore::available();
                self.slow(
                    move || enrol(registry, request, keyring),
                    ServerMessage::SignedIn,
                )
            }
            Mode::KeyPair {
                setup,
                passphrase,
                confirm,
                recovery,
            } => {
                let Some(account) = self.account().cloned() else {
                    return Task::none();
                };
                let (registry, keys) = (self.registry.clone(), self.keys);
                let secret = passphrase.clone();
                if *setup {
                    if passphrase != confirm {
                        self.error = Some("The passphrases don't match.".into());
                        return Task::none();
                    }
                    return self.slow(
                        move || set_up_key_pair(&account, keys, secret),
                        ServerMessage::KeyPairSetUp,
                    );
                }
                let recovery = *recovery;
                self.slow(
                    move || unlock_key_pair(&registry, &account, keys, secret, recovery),
                    ServerMessage::KeyPairDone,
                )
            }
            Mode::ChangePassphrase { old, new, confirm } => {
                if new != confirm {
                    self.error = Some("The new passphrases don't match.".into());
                    return Task::none();
                }
                let Some(account) = self.account().cloned() else {
                    return Task::none();
                };
                let (old, new) = (old.clone(), new.clone());
                self.slow(
                    move || {
                        account
                            .change_passphrase(old, new)
                            .map_err(|e| e.to_string())
                    },
                    ServerMessage::Done,
                )
            }
            Mode::SetNewPassphrase { new, confirm } => {
                if new != confirm {
                    self.error = Some("The passphrases don't match.".into());
                    return Task::none();
                }
                let Some(account) = self.account().cloned() else {
                    return Task::none();
                };
                let new = new.clone();
                self.slow(
                    move || account.set_new_passphrase(new).map_err(|e| e.to_string()),
                    ServerMessage::Done,
                )
            }
            Mode::ChangePassword {
                current,
                new,
                confirm,
                code,
            } => {
                if new != confirm {
                    self.error = Some("The passwords don't match.".into());
                    return Task::none();
                }
                let Some(account) = self.account().cloned() else {
                    return Task::none();
                };
                let (current, new, code) = (current.clone(), new.clone(), code.trim().to_owned());
                self.slow(
                    move || {
                        account
                            .change_password(current, new, code)
                            .map_err(|e| e.to_string())
                    },
                    ServerMessage::Done,
                )
            }
            _ => Task::none(),
        }
    }

    pub fn view(&self) -> Element<'_, ServerMessage> {
        fn field<'a>(
            placeholder: &'static str,
            value: &'a str,
            i: usize,
            secure: bool,
        ) -> iced::widget::TextInput<'a, ServerMessage> {
            ui::field(placeholder, value)
                .secure(secure)
                .on_input(move |s| ServerMessage::Field(i, s))
                .on_submit(ServerMessage::Submit)
        }
        let go = |label: &'static str, danger: bool| {
            let label = if self.busy { "Working…" } else { label };
            let on_press = (!self.busy).then_some(ServerMessage::Submit);
            if danger {
                ui::primary_button(label, on_press).style(ui::destructive_prominent)
            } else {
                ui::primary_button(label, on_press)
            }
        };
        let note = |s: &'static str| Some(ui::footnote(s).into());
        let account_title = match &self.server {
            Some((_, info, _)) => format!("{} on {}", info.username, info.host),
            None => "Sign In to a Halo Server".into(),
        };
        // Every screen is a title, its sections, and the dialog buttons.
        let (heading, sections, buttons): (
            String,
            Vec<Element<'_, ServerMessage>>,
            Element<'_, ServerMessage>,
        ) = match &self.mode {
            Mode::SignIn {
                url,
                username,
                password,
                totp,
            } => (
                account_title,
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row("Server", field("halo.example.com", url, 0, false)),
                        ui::form_row("User name", field("User name", username, 1, false)),
                        ui::form_row("Password", field("Password", password, 2, true)),
                        ui::form_row("Code", field("From your authenticator app", totp, 3, false)),
                    ],
                    note("Your server's address, and the account its admin made for you."),
                )],
                ui::dialog_buttons(
                    (!self.busy).then_some(("Cancel", ServerMessage::Close)),
                    go("Sign In", false),
                ),
            ),
            Mode::Enrol { info, qr, code, .. } => {
                let mut sections: Vec<Element<'_, ServerMessage>> = vec![ui::footnote(
                    "Your organisation's accounts sign in with a code. Scan this with your \
                     authenticator app, or add the key by hand, then enter the code it shows.",
                )
                .into()];
                if let Some(data) = qr {
                    sections.push(
                        container(crate::qr::code(data, 5.0))
                            .width(Fill)
                            .align_x(iced::Center)
                            .into(),
                    );
                }
                sections.push(
                    container(
                        row![
                            text(info.secret_base32.as_str())
                                .font(Font::MONOSPACE)
                                .size(ui::TITLE3)
                                .width(Fill),
                            ui::secondary_button(
                                "Copy Key",
                                Some(ServerMessage::Copy(info.secret_base32.clone()))
                            ),
                            ui::secondary_button(
                                "Copy Setup Link",
                                Some(ServerMessage::Copy(info.otpauth_uri.clone()))
                            ),
                        ]
                        .spacing(ui::SPACE_S)
                        .align_y(iced::Center),
                    )
                    .padding(ui::SPACE_M)
                    .width(Fill)
                    .style(ui::code_style)
                    .into(),
                );
                sections.push(ui::section(
                    None,
                    vec![ui::form_row(
                        "Code",
                        field("From your authenticator app", code, 0, false),
                    )],
                    None,
                ));
                (
                    "Set Up an Authenticator".into(),
                    sections,
                    ui::dialog_buttons(
                        (!self.busy).then_some(("Cancel", ServerMessage::Close)),
                        go("Sign In", false),
                    ),
                )
            }
            Mode::KeyPair {
                setup,
                passphrase,
                confirm,
                recovery,
            } => {
                let mut rows = vec![ui::form_row(
                    if *recovery {
                        "Recovery Key"
                    } else {
                        "Passphrase"
                    },
                    field(
                        if *recovery {
                            "Recovery Key"
                        } else {
                            "Halo passphrase"
                        },
                        passphrase,
                        0,
                        !*recovery,
                    ),
                )];
                if *setup {
                    rows.push(ui::form_row(
                        "Confirm",
                        field("Confirm the passphrase", confirm, 1, true),
                    ));
                } else {
                    rows.push(ui::form_row(
                        "Use my Recovery Key instead",
                        ui::switch(*recovery).on_toggle(ServerMessage::Recovery),
                    ));
                }
                let mut sections = vec![ui::section(
                    None,
                    rows,
                    note(if *setup {
                        "Choose a Halo passphrase. It encrypts your vaults on this server, and \
                         opens them on each device. The server never sees it."
                    } else {
                        "Enter your Halo passphrase to open this server's vaults on this computer."
                    }),
                )];
                if !*setup && self.account.is_some() {
                    let info = self.server.as_ref().map(|(_, info, _)| info);
                    let reset = info.is_some_and(|i| i.keys_reset);
                    let asked = info.and_then(|i| i.recovery_request);
                    let (line, label) = if reset {
                        (
                            Some(
                                "An administrator reset this account's keys: ask for recovery \
                                  to get your vaults back.",
                            ),
                            "Recover My Account…",
                        )
                    } else if matches!(
                        asked,
                        Some(RecoveryRequestState::Open | RecoveryRequestState::Approved)
                    ) {
                        (
                            Some("You asked a Recovery admin to give you access again."),
                            "See My Recovery Request…",
                        )
                    } else {
                        (None, "Lost your passphrase and Recovery Key?")
                    };
                    let mut lost = column![].spacing(ui::SPACE_S);
                    if let Some(line) = line {
                        lost = lost.push(ui::footnote(line));
                    }
                    sections.push(
                        lost.push(ui::link_button(
                            label,
                            Some(ServerMessage::OpenRecovery(Section::LostKeys)),
                        ))
                        .into(),
                    );
                }
                (
                    if *setup {
                        "Set Up Your Halo Passphrase".into()
                    } else {
                        "Unlock Your Vaults".into()
                    },
                    sections,
                    ui::dialog_buttons(
                        (!self.busy).then_some(("Cancel", ServerMessage::Close)),
                        go(if *setup { "Set Up" } else { "Unlock" }, false),
                    ),
                )
            }
            Mode::RecoveryKey(code) => (
                "Your Recovery Key".into(),
                vec![
                    ui::footnote(
                        "If you forget your Halo passphrase, this key is the only way back into \
                         this server's vaults. Write it down or save it in a password manager now.",
                    )
                    .into(),
                    container(
                        row![
                            text(code.as_str())
                                .font(Font::MONOSPACE)
                                .size(ui::TITLE3)
                                .width(Fill),
                            ui::secondary_button("Copy", Some(ServerMessage::Copy(code.clone()))),
                        ]
                        .spacing(ui::SPACE_S)
                        .align_y(iced::Center),
                    )
                    .padding(ui::SPACE_M)
                    .width(Fill)
                    .style(ui::code_style)
                    .into(),
                ],
                ui::dialog_buttons(
                    None,
                    ui::primary_button("I've Saved It", Some(ServerMessage::Back)),
                ),
            ),
            Mode::Account { vaults, new_vault } => (
                account_title,
                self.account_sections(vaults, new_vault),
                ui::dialog_buttons(
                    None,
                    ui::primary_button("Done", (!self.busy).then_some(ServerMessage::Close)),
                ),
            ),
            Mode::ChangePassphrase { old, new, confirm } => (
                "Change Halo Passphrase".into(),
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row("Current", field("Current passphrase", old, 0, true)),
                        ui::form_row("New", field("New passphrase", new, 1, true)),
                        ui::form_row(
                            "Confirm",
                            field("Confirm the new passphrase", confirm, 2, true),
                        ),
                    ],
                    None,
                )],
                ui::dialog_buttons(
                    (!self.busy).then_some(("Cancel", ServerMessage::Back)),
                    go("Change", false),
                ),
            ),
            Mode::SetNewPassphrase { new, confirm } => (
                "Set a New Halo Passphrase".into(),
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row("New", field("New passphrase", new, 0, true)),
                        ui::form_row(
                            "Confirm",
                            field("Confirm the new passphrase", confirm, 1, true),
                        ),
                    ],
                    note(
                        "A new passphrase doesn't need the old one. Every device signed in to \
                         this server uses it; your Recovery Key still works.",
                    ),
                )],
                ui::dialog_buttons(
                    (!self.busy).then_some(("Cancel", ServerMessage::Back)),
                    go("Set Passphrase", false),
                ),
            ),
            Mode::ChangePassword {
                current,
                new,
                confirm,
                code,
            } => (
                "Change Password".into(),
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row("Current", field("Current password", current, 0, true)),
                        ui::form_row("New", field("New password", new, 1, true)),
                        ui::form_row(
                            "Confirm",
                            field("Confirm the new password", confirm, 2, true),
                        ),
                        ui::form_row("Code", field("From your authenticator app", code, 3, false)),
                    ],
                    note(
                        "Your password signs you in to this server; it doesn't unlock your vaults.",
                    ),
                )],
                ui::dialog_buttons(
                    (!self.busy).then_some(("Cancel", ServerMessage::Back)),
                    go("Change Password", false),
                ),
            ),
            Mode::ConfirmSignOut => (
                "Sign out of this server?".into(),
                vec![ui::footnote(
                    "Its vaults stay on this computer, locked, and stop syncing until you sign \
                     in again.",
                )
                .into()],
                ui::dialog_buttons(
                    (!self.busy).then_some(("Cancel", ServerMessage::Back)),
                    ui::primary_button(
                        if self.busy {
                            "Signing Out…"
                        } else {
                            "Sign Out"
                        },
                        (!self.busy).then_some(ServerMessage::ConfirmSignOut),
                    )
                    .style(ui::destructive_prominent),
                ),
            ),
        };
        let mut body = column![ui::title(heading)].spacing(ui::SPACE_M);
        if let Some(e) = &self.error {
            body = body.push(ui::error(e.as_str()));
        }
        for s in sections {
            body = body.push(s);
        }
        body.push(buttons).into()
    }

    /// An account page's sections: the account, security, vaults and removal.
    fn account_sections<'a>(
        &'a self,
        vaults: &'a Option<Vec<ServerVaultInfo>>,
        new_vault: &'a str,
    ) -> Vec<Element<'a, ServerMessage>> {
        let nav = |label: &'static str, message: ServerMessage| {
            button(
                row![
                    ui::body(label).width(Fill),
                    ui::icon(Icon::ChevronRight, ui::CALLOUT).style(ui::secondary_text),
                ]
                .align_y(iced::Center),
            )
            .width(Fill)
            .padding([2, 0])
            .style(ui::list_row(false))
            .on_press_maybe((!self.busy).then_some(message))
            .into()
        };
        let mut out: Vec<Element<'a, ServerMessage>> = Vec::new();

        let mut account_rows: Vec<Element<'a, ServerMessage>> = Vec::new();
        let mut footer = column![].spacing(2);
        if let Some((_, info, status)) = &self.server {
            let label = status_label(status);
            account_rows.push(ui::form_row("Server", ui::body(info.url.as_str())));
            account_rows.push(ui::form_row(
                "Status",
                ui::caption(if label.is_empty() {
                    "In sync".to_owned()
                } else {
                    label.chars().next().map_or_else(String::new, |c| {
                        c.to_uppercase().chain(label.chars().skip(1)).collect()
                    })
                }),
            ));
            if info.plain_http {
                footer = footer.push(ui::footnote(
                    "This server uses plain HTTP: only use it on a network you trust.",
                ));
            }
            footer = footer.push(ui::footnote(format!(
                "This computer is \"{}\" in its device list.",
                device_name()
            )));
        }
        account_rows.push(nav("Sync Now", ServerMessage::SyncNow));
        account_rows.push(nav(
            "Account Activity",
            ServerMessage::OpenRecovery(Section::Activity),
        ));
        account_rows.push(nav("Sign Out", ServerMessage::SignOut));
        out.push(ui::section(
            Some("Account"),
            account_rows,
            Some(footer.into()),
        ));

        let directory = self
            .server
            .as_ref()
            .is_some_and(|(_, info, _)| info.source == AccountSource::Directory);
        let recovery_admin = self
            .server
            .as_ref()
            .is_some_and(|(_, info, _)| info.recovery_admin);
        let mut security = vec![
            nav("Change Halo Passphrase", ServerMessage::ChangePassphrase),
            nav("Set New Passphrase…", ServerMessage::SetNewPassphrase),
            nav("New Recovery Key…", ServerMessage::NewRecoveryKey),
        ];
        if !directory {
            security.push(nav("Change Password", ServerMessage::ChangePassword));
        }
        if recovery_admin {
            security.push(nav(
                "Recovery Admin…",
                ServerMessage::OpenRecovery(Section::Admin),
            ));
        }
        let mut security_note = column![].spacing(2);
        if directory {
            security_note = security_note.push(ui::footnote(
                "Signed in with your organisation's directory account.",
            ));
        }
        security_note = security_note.push(ui::footnote(
            "A new passphrase doesn't need the old one. A new Recovery Key replaces the old \
             one, which stops working.",
        ));
        out.push(ui::section(
            Some("Security"),
            security,
            Some(security_note.into()),
        ));

        let names = self.registry.vaults();
        let mut vault_rows: Vec<Element<'a, ServerMessage>> = Vec::new();
        match vaults {
            None => vault_rows.push(ui::caption("Asking the server…").into()),
            Some(list) => {
                if list.is_empty() {
                    vault_rows.push(ui::caption("None yet.").into());
                }
                for v in list {
                    let local = v
                        .entry_id
                        .as_ref()
                        .and_then(|id| names.iter().find(|e| &e.id == id))
                        .map(|e| e.name.clone());
                    let line = match local {
                        Some(name) => {
                            row![ui::body(name).width(Fill), ui::caption("On this computer")]
                        }
                        None => row![
                            ui::body(format!("Vault {}", &v.vault_id[..8.min(v.vault_id.len())]))
                                .width(Fill),
                            ui::link_button(
                                "Add to This Computer",
                                (!self.busy).then(|| ServerMessage::Attach(v.vault_id.clone())),
                            ),
                        ],
                    };
                    vault_rows.push(line.spacing(ui::SPACE_S).align_y(iced::Center).into());
                }
            }
        }
        vault_rows.push(
            row![
                ui::field("New vault name", new_vault)
                    .on_input(|s| ServerMessage::Field(0, s))
                    .on_submit(ServerMessage::CreateVault)
                    .width(Fill),
                ui::secondary_button("Create", (!self.busy).then_some(ServerMessage::CreateVault)),
            ]
            .spacing(ui::SPACE_S)
            .align_y(iced::Center)
            .into(),
        );
        out.push(ui::section(Some("Vaults on This Server"), vault_rows, None));

        let remove_ok = entries_of(&names, self.account.as_deref().unwrap_or_default()).is_empty();
        if remove_ok {
            out.push(
                row![ui::destructive_button(
                    "Remove This Account",
                    Some(ServerMessage::Remove)
                )]
                .into(),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use halo_server_testserver::{next_code, TestHaloServer, PASSWORD, USERNAME};

    use super::*;
    use crate::worker::blocking as off;

    const PASSPHRASE: &str = "a long halo passphrase 2026";

    #[tokio::test(flavor = "multi_thread")]
    async fn sign_in_set_up_the_key_pair_create_a_vault_and_unlock_it_again() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let events = Events::default();
        let mut pane = ServerPane::sign_in(registry.clone(), events.clone(), KeyStore::Off);

        // Sign in, through the pane's form.
        for (i, value) in [
            server.url(),
            USERNAME.to_owned(),
            PASSWORD.to_owned(),
            next_code(&server.state).await,
        ]
        .into_iter()
        .enumerate()
        {
            let _ = pane.update(ServerMessage::Field(i, value));
        }
        let Mode::SignIn {
            url,
            username,
            password,
            totp,
        } = &pane.mode
        else {
            panic!("the sign-in form");
        };
        let request = ServerSignIn {
            url: url.clone(),
            username: username.clone(),
            password: password.clone(),
            totp: totp.clone(),
            device_name: device_name(),
            platform: platform(),
        };
        let r = registry.clone();
        let signed_in = off(move || sign_in(r, request, false)).await;
        let (_, outcome) = pane.update(ServerMessage::SignedIn(signed_in));
        let Outcome::SignedIn(account) = outcome else {
            panic!("signed in: {:?}", pane.error);
        };
        assert!(
            matches!(pane.mode, Mode::KeyPair { setup: true, .. }),
            "a new account sets up its key pair"
        );

        // Set up the key pair: a Recovery Key to show.
        let a = account.account.clone();
        let set_up = off(move || set_up_key_pair(&a, KeyStore::Off, PASSPHRASE.into())).await;
        let _ = pane.update(ServerMessage::KeyPairSetUp(set_up));
        let Mode::RecoveryKey(code) = &pane.mode else {
            panic!("the Recovery Key is shown: {:?}", pane.error);
        };
        assert!(!code.is_empty());

        // A server vault, made here: registered, unlocked, syncing.
        let a = account.account.clone();
        let entry = off(move || a.create_vault("Shared".into())).await.unwrap();
        let _ = pane.update(ServerMessage::VaultAdded(Ok(entry.clone())));
        assert!(matches!(entry.kind, VaultKind::Server { .. }));
        let core = registry.core(entry.id.clone()).unwrap();
        assert_eq!(core.state(), halo_ffi::VaultState::Unlocked);
        assert_eq!(entries_of(&registry.vaults(), account.id()).len(), 1);

        let _ = pane.update(ServerMessage::Field(0, "Another".into()));
        pane.busy = true; // An earlier Create is still in flight.
        assert_eq!(pane.update(ServerMessage::CreateVault).0.units(), 0);
        assert!(matches!(pane.update(ServerMessage::Close).1, Outcome::Stay));
        pane.busy = false;
        let _ = pane.update(ServerMessage::VaultsListed(
            pane.list_generation - 1,
            Err("stale".into()),
        ));
        assert!(pane.error.is_none());

        // Locked (as at the next launch, with no key kept): the passphrase opens it.
        core.lock();
        account.account.lock_key_pair();
        assert_eq!(core.state(), halo_ffi::VaultState::Locked);
        let (r, a) = (registry.clone(), account.account.clone());
        let unlocked =
            off(move || unlock_key_pair(&r, &a, KeyStore::Off, PASSPHRASE.into(), false)).await;
        assert_eq!(unlocked, Ok(None));
        assert_eq!(core.state(), halo_ffi::VaultState::Unlocked);

        // A wrong passphrase is an error, not a panic.
        account.account.lock_key_pair();
        let (r, a) = (registry.clone(), account.account.clone());
        let wrong = off(move || unlock_key_pair(&r, &a, KeyStore::Off, "nope".into(), false)).await;
        assert!(wrong.is_err());

        // The account's vault list, as the pane shows it.
        let a = account.account.clone();
        let listed = off(move || a.list_vaults().map_err(|e| e.to_string())).await;
        let vaults = listed.clone().unwrap();
        assert_eq!(vaults.len(), 1);
        assert_eq!(vaults[0].entry_id.as_deref(), Some(entry.id.as_str()));
        assert_eq!(status_label(&ServerStatus::SignedOut), "sign in again");

        let _ = pane.update(ServerMessage::SignOut);
        assert!(matches!(pane.mode, Mode::ConfirmSignOut));
        pane.busy = true;
        let (task, outcome) = pane.update(ServerMessage::ConfirmSignOut);
        assert_eq!(task.units(), 0);
        assert!(matches!(outcome, Outcome::Stay));
        let _ = pane.update(ServerMessage::Back);
        assert!(matches!(pane.mode, Mode::ConfirmSignOut));
    }
}

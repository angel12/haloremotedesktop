//! A server account's recovery and activity (the Mac app's RecoveryView,
//! LostKeysView and AccountActivityView): the Recovery admin's screens, asking
//! for recovery after losing the passphrase and Recovery Key, and the
//! account's activity.
//!
//! Every core call but `info()` blocks on the network, so each runs on a worker
//! thread. Passphrases, typed codes and the codes shown once are zeroized when
//! the screen that holds them goes away.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use halo_ffi::{
    ActivityItem, ErrorKind, HaloError, HolderInfo, KeyTrust, RecoveryRequestInfo,
    RecoveryRequestState, RecoveryRequestView, RecoveryRole, RecoveryStatus, RequestVaultState,
    ServerAccount, ServerAccountInfo, VaultRegistry, VaultState,
};
use iced::widget::{button, column, container, qr_code, row, space, text};
use iced::{Element, Fill, Font, Task, Theme};
use zeroize::Zeroize;

use crate::dates::{ago, day, stamp};
use crate::keys::{self, KeyStore};
use crate::server::Event;
use crate::ui::{self, Icon};
use crate::worker::blocking;

/// [`blocking`], but not started until the task is polled.
async fn later<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    blocking(f).await
}

/// How often a waiting request is looked at again.
const POLL: Duration = Duration::from_secs(30);

/// What the core says when an approval stood but a vault was refused.
const APPROVED_BUT: &str = "The request was approved, but";

const KEY_NOT_SAVED: &str =
    "Couldn't save your new key on this device. Unlock with your new passphrase to finish.";

/// Gives each pane its own id, so a timer of a closed pane can't wake a new one.
static NEXT_PANE: AtomicU64 = AtomicU64::new(1);

/// Which part of the pane to show first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Recovery admin: the server's Recovery Key, holders, open requests.
    Admin,
    /// The account's activity on the server.
    Activity,
    /// Lost the passphrase and the Recovery Key: ask an admin, then wait.
    LostKeys,
}

/// A code or passphrase on its way through a message: never printed, wiped
/// when dropped.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn into_string(mut self) -> String {
        std::mem::take(&mut self.0)
    }

    #[cfg(test)]
    pub fn for_test(code: &str) -> Self {
        Self(code.into())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// What asking for recovery came to.
#[derive(Debug, Clone)]
pub enum Asked {
    /// The new Recovery Key, to show once.
    Code(Secret),
    /// A request is open already: show it.
    Pending,
    Failed(String),
}

/// The admin page's data.
#[derive(Debug, Clone)]
pub struct AdminRead {
    status: RecoveryStatus,
    requests: Vec<RecoveryRequestView>,
    holders: Vec<HolderInfo>,
}

/// One read of the user's own request.
#[derive(Debug, Clone)]
pub struct Read {
    /// The request, without its private key (that is saved when it comes).
    info: Option<RecoveryRequestInfo>,
    /// What to tell the person, if something happened.
    notice: Option<String>,
    /// Keys were adopted or vaults opened by this read.
    changed: bool,
}

enum Mode {
    None,
    /// A new break-glass code, shown once and typed back before anything is
    /// uploaded.
    ShowCode {
        code: String,
        replacing: bool,
        typed: String,
        error: Option<String>,
    },
    UseBreakGlass {
        code: String,
        error: Option<String>,
    },
    ConfirmReplace,
    ConfirmApprove(String),
    ConfirmDeny(String),
    /// Lost keys: the new passphrase for the requested key pair.
    NewPassphrase {
        passphrase: String,
        confirm: String,
    },
    /// The new Recovery Key, shown once.
    RecoveryKey(String),
    ConfirmCancel,
}

impl Mode {
    fn new_passphrase() -> Self {
        Mode::NewPassphrase {
            passphrase: String::new(),
            confirm: String::new(),
        }
    }
}

impl Drop for Mode {
    fn drop(&mut self) {
        match self {
            Mode::ShowCode { code, typed, .. } => {
                code.zeroize();
                typed.zeroize();
            }
            Mode::UseBreakGlass { code, .. } => code.zeroize(),
            Mode::NewPassphrase {
                passphrase,
                confirm,
            } => {
                passphrase.zeroize();
                confirm.zeroize();
            }
            Mode::RecoveryKey(code) => code.zeroize(),
            _ => {}
        }
    }
}

pub struct RecoveryPane {
    /// The account's id.
    pub account: String,
    id: u64,
    registry: Arc<VaultRegistry>,
    server: Arc<ServerAccount>,
    keys: KeyStore,
    info: ServerAccountInfo,
    /// The section the app opened, to know what else to offer.
    start: Section,
    section: Section,
    mode: Mode,
    /// A call other than a reload is running.
    busy: bool,
    error: Option<String>,
    /// Something to look at that isn't a failure.
    warning: Option<String>,
    notice: Option<String>,

    // Admin
    status: Option<RecoveryStatus>,
    qr: Option<qr_code::Data>,
    requests: Vec<RecoveryRequestView>,
    holders: Vec<HolderInfo>,
    admin_loaded: bool,
    loading_admin: bool,
    reload_again: bool,
    /// The request being approved, and how far its pass is.
    approving: Option<String>,
    progress: Option<(u32, u32)>,
    /// The key pair's lock state at the last look: a change reloads.
    unlocked: bool,

    // Activity
    activity: Vec<ActivityItem>,
    next: Option<u64>,
    activity_loaded: bool,
    loading_activity: bool,

    // Lost keys
    request: Option<RecoveryRequestInfo>,
    request_loaded: bool,
    loading_request: bool,
    /// A timer is out.
    poll_armed: bool,
}

#[derive(Debug, Clone)]
pub enum RecoveryMessage {
    Close,
    Show(Section),
    Field(usize, String),
    /// Enter, or the page's main button: acts on what the screen is for.
    Submit,
    /// Leaves a confirmation or a code screen.
    Back,
    CopyCode,

    // Admin
    AdminRead(Result<AdminRead, String>),
    SetUp,
    AskReplace,
    AskBreakGlass,
    CodeMade(bool, Result<Secret, String>),
    CodeConfirmed(Result<(), String>),
    BreakGlassUsed(Result<(), String>),
    MakeHolder,
    HolderMade(Result<(), String>),
    Share(String),
    Shared(String, Result<(), String>),
    AskApprove(String),
    AskDeny(String),
    Decided {
        id: String,
        approved: bool,
        result: Result<(), String>,
    },

    // Activity
    LoadMore,
    ActivityRead {
        replacing: bool,
        result: Result<Page, String>,
    },

    // Lost keys
    Asked(Asked),
    RequestRead(Result<Read, String>),
    /// Check Again.
    Check,
    AskCancel,
    Cancelled(Result<(), String>),
    Poll(u64),
}

pub enum Outcome {
    Stay,
    Close,
    /// The key pair or the account's vaults changed (keys adopted, vaults
    /// opened): the app refreshes its servers and vaults.
    Changed,
}

impl RecoveryPane {
    pub fn open(
        registry: Arc<VaultRegistry>,
        server: Arc<ServerAccount>,
        keys: KeyStore,
        section: Section,
    ) -> (Self, Task<RecoveryMessage>) {
        let info = server.info();
        let mut pane = Self {
            account: info.account_id.clone(),
            id: NEXT_PANE.fetch_add(1, Ordering::Relaxed),
            registry,
            server,
            keys,
            unlocked: info.key_pair_unlocked,
            info,
            start: section,
            section,
            mode: Mode::None,
            busy: false,
            error: None,
            warning: None,
            notice: None,
            status: None,
            qr: None,
            requests: Vec::new(),
            holders: Vec::new(),
            admin_loaded: false,
            loading_admin: false,
            reload_again: false,
            approving: None,
            progress: None,
            activity: Vec::new(),
            next: None,
            activity_loaded: false,
            loading_activity: false,
            request: None,
            request_loaded: false,
            loading_request: false,
            poll_armed: false,
        };
        let task = pane.enter(section);
        (pane, task)
    }

    pub fn showing_recovery_key(&self) -> bool {
        matches!(self.mode, Mode::RecoveryKey(_))
    }

    pub fn take_recovery_key(&mut self) -> Option<String> {
        let Mode::RecoveryKey(code) = &mut self.mode else {
            return None;
        };
        Some(std::mem::take(code))
    }

    pub fn section(&self) -> Section {
        self.section
    }

    /// Switches to `section` and loads it.
    fn enter(&mut self, section: Section) -> Task<RecoveryMessage> {
        // App invalidates the previous section's asynchronous results.
        if self.section != section {
            self.loading_admin = false;
            self.loading_activity = false;
            self.loading_request = false;
            self.poll_armed = false;
        }
        self.section = section;
        self.error = None;
        self.warning = None;
        self.notice = None;
        self.mode = match section {
            Section::LostKeys => Mode::new_passphrase(),
            _ => Mode::None,
        };
        match section {
            Section::Admin => self.reload_admin(),
            Section::Activity => self.load_activity(None),
            Section::LostKeys => self.read_request(),
        }
    }

    pub fn event(&mut self, event: &Event) -> Task<RecoveryMessage> {
        self.info = self.server.info();
        match event {
            Event::Status(account) if *account == self.account => {
                let unlocked = self.info.key_pair_unlocked;
                if unlocked == self.unlocked {
                    return Task::none();
                }
                self.unlocked = unlocked;
                match self.section {
                    Section::Admin => self.reload_admin(),
                    Section::LostKeys => self.read_request(),
                    Section::Activity => Task::none(),
                }
            }
            Event::RecoveryRequests { account } | Event::RecoveryHolders { account }
                if *account == self.account && self.section == Section::Admin =>
            {
                self.reload_admin()
            }
            Event::RecoveryProgress {
                account,
                done,
                total,
            } if *account == self.account => {
                if self.approving.is_some() {
                    self.progress = Some((*done, *total));
                }
                Task::none()
            }
            Event::RecoveryRequest { account, .. }
                if *account == self.account && self.section == Section::LostKeys =>
            {
                self.read_request()
            }
            _ => Task::none(),
        }
    }

    pub fn update(&mut self, message: RecoveryMessage) -> (Task<RecoveryMessage>, Outcome) {
        self.info = self.server.info();
        let mut outcome = Outcome::Stay;
        let task = match message {
            RecoveryMessage::Close if self.busy => Task::none(),
            RecoveryMessage::Close => return (Task::none(), Outcome::Close),
            RecoveryMessage::Show(section) => {
                if self.busy || matches!(self.mode, Mode::RecoveryKey(_)) {
                    Task::none()
                } else {
                    self.enter(section)
                }
            }
            RecoveryMessage::Field(i, value) => {
                self.field(i, value);
                Task::none()
            }
            RecoveryMessage::Submit => self.submit(),
            RecoveryMessage::Back => self.back(),
            RecoveryMessage::CopyCode => match &self.mode {
                Mode::ShowCode { code, .. } | Mode::RecoveryKey(code) => {
                    iced::clipboard::write(code.clone())
                }
                _ => Task::none(),
            },

            RecoveryMessage::AdminRead(result) => {
                self.loading_admin = false;
                self.admin_loaded = true;
                match result {
                    Ok(read) => {
                        self.qr = read
                            .status
                            .qr
                            .as_deref()
                            .and_then(|q| qr_code::Data::new(q).ok());
                        self.status = Some(read.status);
                        self.requests = read.requests;
                        self.holders = read.holders;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.catch_up()
            }
            RecoveryMessage::SetUp => self.make_code(false),
            RecoveryMessage::AskReplace => {
                self.mode = Mode::ConfirmReplace;
                Task::none()
            }
            RecoveryMessage::AskBreakGlass => {
                self.mode = Mode::UseBreakGlass {
                    code: String::new(),
                    error: None,
                };
                Task::none()
            }
            RecoveryMessage::CodeMade(replacing, result) => {
                self.busy = false;
                match result {
                    Ok(mut code) => {
                        self.error = None;
                        self.mode = Mode::ShowCode {
                            code: std::mem::take(&mut code.0),
                            replacing,
                            typed: String::new(),
                            error: None,
                        };
                    }
                    Err(e) => {
                        self.mode = Mode::None;
                        self.error = Some(e);
                    }
                }
                Task::none()
            }
            RecoveryMessage::CodeConfirmed(result) => {
                self.busy = false;
                match result {
                    Ok(()) => {
                        let replacing = matches!(
                            self.mode,
                            Mode::ShowCode {
                                replacing: true,
                                ..
                            }
                        );
                        self.mode = Mode::None;
                        self.error = None;
                        self.notice = Some(
                            if replacing {
                                "The recovery key was replaced. Vaults move to it when a \
                                 Manager opens them."
                            } else {
                                "Recovery is set up."
                            }
                            .into(),
                        );
                        self.reload_admin()
                    }
                    Err(e) => {
                        // A wrong code: they can type it again.
                        if let Mode::ShowCode { error, .. } = &mut self.mode {
                            *error = Some(e);
                        }
                        Task::none()
                    }
                }
            }
            RecoveryMessage::BreakGlassUsed(result) => {
                self.busy = false;
                match result {
                    Ok(()) => {
                        self.mode = Mode::None;
                        self.error = None;
                        self.notice = Some("You can act as a holder until Halo locks.".into());
                        self.reload_admin()
                    }
                    Err(e) => {
                        if let Mode::UseBreakGlass { error, .. } = &mut self.mode {
                            *error = Some(e);
                        }
                        Task::none()
                    }
                }
            }
            RecoveryMessage::MakeHolder => {
                let server = self.server.clone();
                self.run(move || server.make_me_a_holder().map_err(|e| e.to_string()))
                    .map(RecoveryMessage::HolderMade)
            }
            RecoveryMessage::HolderMade(result) => {
                self.busy = false;
                match result {
                    Ok(()) => {
                        self.error = None;
                        self.notice = Some("You now hold the recovery key.".into());
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reload_admin()
            }
            RecoveryMessage::Share(user) => {
                let server = self.server.clone();
                let who = user.clone();
                self.run(move || server.share_recovery_key(who).map_err(|e| e.to_string()))
                    .map(move |result| RecoveryMessage::Shared(user.clone(), result))
            }
            RecoveryMessage::Shared(user, result) => {
                self.busy = false;
                match result {
                    Ok(()) => {
                        let name = self
                            .holders
                            .iter()
                            .find(|h| h.user_id == user)
                            .map_or("They".into(), |h| h.username.clone());
                        self.holders.retain(|h| h.user_id != user);
                        self.error = None;
                        self.notice = Some(format!("{name} now holds the recovery key."));
                    }
                    Err(e) => self.error = Some(e),
                }
                self.catch_up()
            }
            RecoveryMessage::AskApprove(id) => {
                self.error = None;
                self.warning = None;
                self.mode = Mode::ConfirmApprove(id);
                Task::none()
            }
            RecoveryMessage::AskDeny(id) => {
                self.error = None;
                self.warning = None;
                self.mode = Mode::ConfirmDeny(id);
                Task::none()
            }
            RecoveryMessage::Decided {
                id,
                approved,
                result,
            } => {
                self.busy = false;
                self.approving = None;
                self.progress = None;
                let name = self
                    .requests
                    .iter()
                    .find(|r| r.id == id)
                    .map_or("The request".into(), |r| r.username.clone());
                let stood = match result {
                    Ok(()) => {
                        self.notice = Some(if approved {
                            format!("{name} was approved.")
                        } else {
                            format!("{name}'s request was denied.")
                        });
                        true
                    }
                    // The approval stood: say what needs attention, don't
                    // offer to approve again.
                    Err(e) if approved && e.starts_with(APPROVED_BUT) => {
                        self.warning = Some(e);
                        true
                    }
                    Err(e) => {
                        self.error = Some(e);
                        false
                    }
                };
                if stood {
                    self.requests.retain(|r| r.id != id);
                }
                self.mode = Mode::None;
                self.reload_admin()
            }

            RecoveryMessage::LoadMore => match self.next {
                Some(before) => self.load_activity(Some(before)),
                None => Task::none(),
            },
            RecoveryMessage::ActivityRead { replacing, result } => {
                self.loading_activity = false;
                self.activity_loaded = true;
                match result {
                    Ok((items, next)) => {
                        if replacing {
                            self.activity = items;
                        } else {
                            self.activity.extend(items);
                        }
                        self.next = next;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }

            RecoveryMessage::Asked(asked) => {
                self.busy = false;
                match asked {
                    Asked::Code(code) => {
                        self.error = None;
                        self.mode = Mode::RecoveryKey(code.into_string());
                        Task::none()
                    }
                    // One is open already: its status is the answer.
                    Asked::Pending => {
                        self.error = None;
                        self.read_request()
                    }
                    Asked::Failed(e) => {
                        self.error = Some(e);
                        Task::none()
                    }
                }
            }
            RecoveryMessage::RequestRead(result) => {
                self.loading_request = false;
                let mut task = Task::none();
                match result {
                    Ok(read) => {
                        let was = self.request.as_ref().map(|r| r.state);
                        let now = read.info.as_ref().map(|r| r.state);
                        if read.changed || (self.request_loaded && was != now) {
                            outcome = Outcome::Changed;
                        }
                        if let Some(notice) = read.notice {
                            self.notice = Some(notice);
                        }
                        self.request = read.info;
                        self.error = None;
                        self.request_loaded = true;
                        task = self.arm();
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.request_loaded = true;
                    }
                }
                task
            }
            RecoveryMessage::Check => self.read_request(),
            RecoveryMessage::AskCancel => {
                self.mode = Mode::ConfirmCancel;
                Task::none()
            }
            RecoveryMessage::Cancelled(result) => {
                self.busy = false;
                self.mode = Mode::new_passphrase();
                match result {
                    Ok(()) => self.error = None,
                    Err(e) => self.error = Some(e),
                }
                self.read_request()
            }
            RecoveryMessage::Poll(id) => {
                if id != self.id {
                    return (Task::none(), Outcome::Stay);
                }
                self.poll_armed = false;
                if self.section == Section::LostKeys && self.waiting() {
                    Task::batch([self.read_request(), self.arm()])
                } else {
                    Task::none()
                }
            }
        };
        (task, outcome)
    }

    fn field(&mut self, i: usize, value: String) {
        match (&mut self.mode, i) {
            (Mode::ShowCode { typed, error, .. }, 0) => {
                *typed = value;
                *error = None;
            }
            (Mode::UseBreakGlass { code, error }, 0) => {
                *code = value;
                *error = None;
            }
            (Mode::NewPassphrase { passphrase, .. }, 0) => *passphrase = value,
            (Mode::NewPassphrase { confirm, .. }, 1) => *confirm = value,
            _ => {}
        }
    }

    /// Leaves a confirmation or a code screen: nothing was done.
    fn back(&mut self) -> Task<RecoveryMessage> {
        match &self.mode {
            Mode::RecoveryKey(_) => {
                // "I've Saved It": on to the request's status.
                self.mode = Mode::new_passphrase();
                return self.read_request();
            }
            _ if self.busy => {}
            Mode::ConfirmCancel => self.mode = Mode::new_passphrase(),
            Mode::None | Mode::NewPassphrase { .. } => {}
            _ => {
                self.mode = Mode::None;
                return self.catch_up();
            }
        }
        Task::none()
    }

    /// Runs `f` on a worker with `busy` set.
    fn run<T: Send + 'static>(&mut self, f: impl FnOnce() -> T + Send + 'static) -> Task<T> {
        self.busy = true;
        self.error = None;
        Task::perform(later(f), std::convert::identity)
    }

    /// The page's main action, for the current screen.
    fn submit(&mut self) -> Task<RecoveryMessage> {
        if self.busy {
            return Task::none();
        }
        let server = self.server.clone();
        match &self.mode {
            Mode::ShowCode { typed, .. } => {
                let typed = typed.trim().to_owned();
                if typed.is_empty() {
                    return Task::none();
                }
                self.run(move || {
                    let mut typed = typed;
                    let result = server
                        .confirm_break_glass_code(typed.clone())
                        .map_err(|e| e.to_string());
                    typed.zeroize();
                    result
                })
                .map(RecoveryMessage::CodeConfirmed)
            }
            Mode::UseBreakGlass { code, .. } => {
                let code = code.trim().to_owned();
                if code.is_empty() {
                    return Task::none();
                }
                self.run(move || {
                    let mut code = code;
                    let result = server
                        .use_break_glass_code(code.clone())
                        .map_err(|e| e.to_string());
                    code.zeroize();
                    result
                })
                .map(RecoveryMessage::BreakGlassUsed)
            }
            // The confirmation stays until the code arrives.
            Mode::ConfirmReplace => self.make_code(true),
            Mode::ConfirmApprove(id) => {
                let id = id.clone();
                if !self.requests.iter().any(|r| r.id == id) {
                    self.mode = Mode::None;
                    self.error = Some("This request is no longer open.".into());
                    return self.catch_up();
                }
                self.approving = Some(id.clone());
                self.progress = None;
                self.warning = None;
                let again = id.clone();
                self.run(move || {
                    server
                        .approve_recovery_request(id)
                        .map_err(|e| e.to_string())
                })
                .map(move |result| RecoveryMessage::Decided {
                    id: again.clone(),
                    approved: true,
                    result,
                })
            }
            Mode::ConfirmDeny(id) => {
                let id = id.clone();
                if !self.requests.iter().any(|r| r.id == id) {
                    self.mode = Mode::None;
                    self.error = Some("This request is no longer open.".into());
                    return self.catch_up();
                }
                let again = id.clone();
                self.run(move || server.deny_recovery_request(id).map_err(|e| e.to_string()))
                    .map(move |result| RecoveryMessage::Decided {
                        id: again.clone(),
                        approved: false,
                        result,
                    })
            }
            Mode::ConfirmCancel => self
                .run(move || server.cancel_recovery_request().map_err(|e| e.to_string()))
                .map(RecoveryMessage::Cancelled),
            Mode::NewPassphrase {
                passphrase,
                confirm,
            } => {
                if passphrase.is_empty() {
                    return Task::none();
                }
                if passphrase != confirm {
                    self.error = Some("The two passphrases don't match.".into());
                    return Task::none();
                }
                let passphrase = passphrase.clone();
                self.run(move || ask(&server, passphrase))
                    .map(RecoveryMessage::Asked)
            }
            Mode::None | Mode::RecoveryKey(_) => Task::none(),
        }
    }

    /// Set Up Recovery, or (confirmed) Replace Recovery Key: a new break-glass
    /// code to show. Nothing is uploaded until it is typed back.
    fn make_code(&mut self, replacing: bool) -> Task<RecoveryMessage> {
        let server = self.server.clone();
        self.run(move || {
            let code = if replacing {
                server.replace_recovery_key()
            } else {
                server.set_up_recovery()
            };
            code.map(Secret).map_err(|e| e.to_string())
        })
        .map(move |result| RecoveryMessage::CodeMade(replacing, result))
    }

    /// Reads the status, requests and waiting holders. Held back while a call
    /// runs or a request is being decided (approvals act on the last list).
    fn reload_admin(&mut self) -> Task<RecoveryMessage> {
        let deciding = matches!(self.mode, Mode::ConfirmApprove(_) | Mode::ConfirmDeny(_));
        if self.loading_admin || self.busy || deciding {
            self.reload_again = true;
            return Task::none();
        }
        self.loading_admin = true;
        self.reload_again = false;
        let server = self.server.clone();
        Task::perform(
            later(move || read_admin(&server)),
            RecoveryMessage::AdminRead,
        )
    }

    /// Runs a reload that was held back, once nothing stands in its way.
    fn catch_up(&mut self) -> Task<RecoveryMessage> {
        if self.reload_again && self.section == Section::Admin {
            self.reload_admin()
        } else {
            Task::none()
        }
    }

    fn load_activity(&mut self, before: Option<u64>) -> Task<RecoveryMessage> {
        if self.loading_activity {
            return Task::none();
        }
        self.loading_activity = true;
        let server = self.server.clone();
        Task::perform(
            later(move || read_activity(&server, before)),
            move |result| RecoveryMessage::ActivityRead {
                replacing: before.is_none(),
                result,
            },
        )
    }

    /// Reads the user's own request. That also adopts the new keys once it was
    /// approved, saves their private key, and opens the recovered vaults.
    fn read_request(&mut self) -> Task<RecoveryMessage> {
        if self.loading_request {
            return Task::none();
        }
        self.loading_request = true;
        let (registry, server, keys) = (self.registry.clone(), self.server.clone(), self.keys);
        Task::perform(
            later(move || read_and_adopt(&registry, &server, keys)),
            RecoveryMessage::RequestRead,
        )
    }

    /// The request is open or approved: it is worth looking at again.
    fn waiting(&self) -> bool {
        matches!(
            self.request.as_ref().map(|r| r.state),
            Some(RecoveryRequestState::Open | RecoveryRequestState::Approved)
        )
    }

    /// Looks again in 30 seconds while the request waits. The sleep runs on a
    /// plain thread; if the pane is gone by then the message is ignored.
    fn arm(&mut self) -> Task<RecoveryMessage> {
        if self.poll_armed || self.section != Section::LostKeys || !self.waiting() {
            return Task::none();
        }
        self.poll_armed = true;
        let id = self.id;
        Task::perform(later(|| std::thread::sleep(POLL)), move |()| {
            RecoveryMessage::Poll(id)
        })
    }

    /// Which sections to offer.
    fn sections(&self) -> Vec<(Section, &'static str)> {
        let mut all = Vec::new();
        if self.info.recovery_admin || self.start == Section::Admin {
            all.push((Section::Admin, "Recovery Admin"));
        }
        all.push((Section::Activity, "Account Activity"));
        if self.start == Section::LostKeys || self.info.keys_reset {
            all.push((Section::LostKeys, "Lost Keys"));
        }
        all
    }

    pub fn view(&self) -> Element<'_, RecoveryMessage> {
        let title = match self.section {
            Section::Admin => "Recovery",
            Section::Activity => "Account Activity",
            Section::LostKeys => "Recover Your Account",
        };
        let mut body = column![ui::title(title)].spacing(ui::SPACE_M);

        let tabs = self.sections();
        if tabs.len() > 1 {
            let free = !self.busy && !matches!(self.mode, Mode::RecoveryKey(_));
            let mut bar = row![].spacing(2);
            for (section, label) in tabs {
                bar = bar.push(
                    button(text(label).size(ui::CALLOUT))
                        .padding([2, 10])
                        .style(ui::segment(section == self.section))
                        .on_press_maybe(
                            (free && section != self.section)
                                .then_some(RecoveryMessage::Show(section)),
                        ),
                );
            }
            body = body.push(container(bar).padding(2).style(ui::group_style));
        }

        let is_modal = matches!(
            self.mode,
            Mode::ShowCode { .. }
                | Mode::UseBreakGlass { .. }
                | Mode::ConfirmReplace
                | Mode::ConfirmApprove(_)
                | Mode::ConfirmDeny(_)
                | Mode::RecoveryKey(_)
                | Mode::ConfirmCancel
        );
        body = if is_modal {
            body.push(self.modal())
        } else {
            match self.section {
                Section::Admin => body.push(self.admin_view()),
                Section::Activity => body.push(self.activity_view()),
                Section::LostKeys => body.push(self.lost_keys_view()),
            }
        };

        if let Some(w) = &self.warning {
            body = body.push(warning_row(w.clone()));
        }
        if let Some(n) = &self.notice {
            body = body.push(ui::footnote(n.as_str()));
        }
        if let Some(e) = &self.error {
            body = body.push(ui::error(e.as_str()));
        }
        if !is_modal {
            body = body.push(ui::dialog_buttons(
                None,
                ui::primary_button("Done", (!self.busy).then_some(RecoveryMessage::Close)),
            ));
        }
        body.into()
    }

    /// The screens that replace the page: a code to save, a break-glass code
    /// to type, or a question to answer.
    fn modal(&self) -> Element<'_, RecoveryMessage> {
        let go = |label: &'static str, working: &'static str, on: bool| {
            ui::primary_button(
                if self.busy { working } else { label },
                (on && !self.busy).then_some(RecoveryMessage::Submit),
            )
        };
        let back = |label: &'static str| {
            ui::secondary_button(label, (!self.busy).then_some(RecoveryMessage::Back))
        };
        match &self.mode {
            Mode::ShowCode {
                code,
                replacing,
                typed,
                error,
            } => {
                let mut c = column![
                    ui::title("Save the Break-Glass Code"),
                    ui::footnote("Print it or write it down. It's the only copy outside Halo."),
                    mono(code.as_str(), ui::BODY),
                    row![
                        space::horizontal(),
                        ui::link_button("Copy", Some(RecoveryMessage::CopyCode)),
                    ],
                    ui::section(
                        None,
                        vec![ui::field("Break-glass code", typed)
                            .on_input(|s| RecoveryMessage::Field(0, s))
                            .on_submit(RecoveryMessage::Submit)
                            .into()],
                        Some(ui::footnote("Type the whole code to confirm you have it.").into()),
                    ),
                ]
                .spacing(ui::SPACE_M);
                if let Some(e) = error {
                    c = c.push(ui::error(e.as_str()));
                }
                c.push(buttons(
                    Some(back("Cancel")),
                    go(
                        if *replacing {
                            "Replace Key"
                        } else {
                            "Set Up Recovery"
                        },
                        "Working…",
                        !typed.trim().is_empty(),
                    ),
                ))
                .into()
            }
            Mode::UseBreakGlass { code, error } => {
                let mut c = column![
                    ui::title("Use Break-Glass Code"),
                    ui::footnote(
                        "With the printed break-glass code you can act as a holder until Halo \
                         locks. Halo checks it against the server's recovery key and keeps it \
                         only until then."
                    ),
                    ui::section(
                        None,
                        vec![ui::field("Break-glass code", code)
                            .secure(true)
                            .on_input(|s| RecoveryMessage::Field(0, s))
                            .on_submit(RecoveryMessage::Submit)
                            .into()],
                        None,
                    ),
                ]
                .spacing(ui::SPACE_M);
                if let Some(e) = error {
                    c = c.push(ui::error(e.as_str()));
                }
                c.push(buttons(
                    Some(back("Cancel")),
                    go("Use Code", "Checking…", !code.trim().is_empty()),
                ))
                .into()
            }
            Mode::ConfirmReplace => column![
                ui::title("Replace the recovery key?"),
                ui::footnote(
                    "You'll get a new break-glass code, and the old code stops working. Every \
                     holder gets the new key; vaults move to it when a Manager opens them."
                ),
                buttons(
                    Some(back("Cancel")),
                    go("Replace Recovery Key", "Working…", true)
                ),
            ]
            .spacing(ui::SPACE_M)
            .into(),
            Mode::ConfirmApprove(id) => self.request_view(id, true),
            Mode::ConfirmDeny(id) => self.request_view(id, false),
            Mode::RecoveryKey(code) => {
                column![
                ui::title("Save Your New Recovery Key"),
                ui::footnote(
                    "Print it or write it down. It unlocks your account if you forget your new \
                     passphrase, and Halo can't show it again."
                ),
                mono(code.as_str(), ui::TITLE3),
                buttons(
                    Some(ui::secondary_button("Copy", Some(RecoveryMessage::CopyCode))),
                    ui::primary_button("I've Saved It", Some(RecoveryMessage::Back)),
                ),
            ]
                .spacing(ui::SPACE_M)
                .into()
            }
            Mode::ConfirmCancel => column![
                ui::title("Cancel your recovery request?"),
                ui::footnote("Do this if your passphrase turned up. You can ask again later."),
                buttons(
                    Some(back("Keep Waiting")),
                    ui::push(if self.busy {
                        "Working…"
                    } else {
                        "Cancel Request"
                    })
                    .style(ui::destructive_prominent)
                    .on_press_maybe((!self.busy).then_some(RecoveryMessage::Submit)),
                ),
            ]
            .spacing(ui::SPACE_M)
            .into(),
            Mode::None | Mode::NewPassphrase { .. } => column![].into(),
        }
    }

    /// One open request to approve or deny: the person, their new fingerprint
    /// to compare, and the vaults it brings back.
    fn request_view(&self, id: &str, approve: bool) -> Element<'_, RecoveryMessage> {
        let back = || ui::secondary_button("Back", (!self.busy).then_some(RecoveryMessage::Back));
        let Some(request) = self.requests.iter().find(|r| r.id == id) else {
            return column![
                ui::footnote("This request is no longer open."),
                buttons(None, back()),
            ]
            .spacing(ui::SPACE_M)
            .into();
        };
        let mut facts: Vec<Element<'_, RecoveryMessage>> = vec![ui::form_row(
            "Asked",
            ui::caption(stamp(request.created_at)),
        )];
        if let Some(device) = &request.device_name {
            facts.push(ui::form_row("Device", ui::caption(device.as_str())));
        }
        if let Some(ip) = &request.ip {
            facts.push(ui::form_row("IP address", ui::caption(ip.as_str())));
        }
        let mut c = column![
            ui::title(format!("{}'s recovery request", request.username)),
            ui::section(None, facts, None),
            ui::section(
                Some("New fingerprint"),
                vec![mono(
                    if request.fingerprint.is_empty() {
                        "No fingerprint"
                    } else {
                        request.fingerprint.as_str()
                    },
                    ui::CALLOUT,
                )],
                Some(
                    ui::footnote(format!(
                        "Check with {} in person or by phone and compare this fingerprint with \
                         the one on their screen.",
                        request.username
                    ))
                    .into(),
                ),
            ),
            ui::body(vault_counts(
                request.recoverable_vaults,
                request.manager_vaults,
            )),
            ui::footnote(format!(
                "Recoverable vaults come back from their recovery copies. The others come \
                 back when a Manager re-adds {}.",
                request.username
            )),
        ]
        .spacing(ui::SPACE_M);
        let locked = !self.info.key_pair_unlocked;
        if locked {
            c = c.push(warning_row(
                "Unlock your Halo key pair to use recovery.".into(),
            ));
        }
        let busy_here = self.approving.as_deref() == Some(id);
        if busy_here {
            c = c.push(ui::footnote(match self.progress {
                Some((done, total)) if total > 0 => {
                    format!("Recovering vaults: {done} of {total}")
                }
                _ => "Approving…".into(),
            }));
        }
        if !approve {
            c = c.push(ui::footnote(format!(
                "{} is told to contact their administrator.",
                request.username
            )));
        }
        let action = if approve {
            ui::primary_button(
                if busy_here { "Approving…" } else { "Approve" },
                (!self.busy && !locked && !request.fingerprint.is_empty())
                    .then_some(RecoveryMessage::Submit),
            )
        } else {
            ui::push("Deny")
                .style(ui::destructive_prominent)
                .on_press_maybe((!self.busy && !locked).then_some(RecoveryMessage::Submit))
        };
        c.push(buttons(Some(back()), action)).into()
    }

    fn admin_view(&self) -> Element<'_, RecoveryMessage> {
        let mut c = column![].spacing(ui::SPACE_M);
        let Some(status) = &self.status else {
            return c
                .push(ui::section(
                    Some("Recovery Key"),
                    vec![ui::caption(if self.admin_loaded {
                        "Couldn't read the recovery status."
                    } else {
                        "Asking the server…"
                    })
                    .into()],
                    None,
                ))
                .into();
        };
        let mut key: Vec<Element<'_, RecoveryMessage>> = Vec::new();
        match (&status.fingerprint, status.set_up) {
            (Some(fingerprint), true) => {
                key.push(mono(fingerprint.as_str(), ui::CALLOUT));
                if let Some(data) = &self.qr {
                    key.push(crate::qr::code(data, 4.0).into());
                }
            }
            _ => key.push(ui::caption("Not set up").into()),
        }
        if let Some(role) = role_title(status.role) {
            key.push(ui::form_row("You", ui::caption(role)));
        }
        if status.key_changed {
            key.push(
                ui::footnote(
                    "The server's recovery key changed, and this device can't confirm the new \
                     one. Nothing uses it until it is checked: compare this fingerprint with \
                     another Recovery admin.",
                )
                .style(ui::tone_text(ui::Tone::Attention))
                .into(),
            );
        }
        let locked = !self.info.key_pair_unlocked;
        let can = !locked && !self.busy;
        let holds_key = matches!(status.role, RecoveryRole::Holder | RecoveryRole::BreakGlass);
        let mut footer = column![].spacing(4);
        if !status.set_up && !self.info.recovery_admin {
            footer = footer.push(ui::footnote(format!(
                "A Recovery admin sets up recovery for {}.",
                self.info.host
            )));
        }
        c = c.push(ui::section(Some("Recovery Key"), key, Some(footer.into())));
        if locked && (status.set_up || self.info.recovery_admin) {
            c = c.push(warning_row(
                "Unlock your Halo key pair to use recovery.".into(),
            ));
        }
        let secondary = |label: &'static str, message: RecoveryMessage| {
            ui::secondary_button(label, can.then_some(message))
        };
        if !status.set_up {
            if self.info.recovery_admin {
                c = c.push(ui::section(
                    None,
                    vec![left(secondary("Set Up Recovery…", RecoveryMessage::SetUp))],
                    Some(
                        ui::footnote(
                            "Lets Recovery admins give people who lost their passphrase and \
                             Recovery Key new keys. You'll get a break-glass code to print or \
                             write down.",
                        )
                        .into(),
                    ),
                ));
            }
            return c.into();
        }
        if !holds_key {
            return c
                .push(ui::section(
                    None,
                    vec![left(secondary(
                        "Use Break-Glass Code…",
                        RecoveryMessage::AskBreakGlass,
                    ))],
                    Some(
                        ui::footnote(
                            "With the printed break-glass code you can act as a holder until \
                             Halo locks. Nothing is stored.",
                        )
                        .into(),
                    ),
                ))
                .into();
        }

        if !self.holders.is_empty() {
            let mut rows: Vec<Element<'_, RecoveryMessage>> = Vec::new();
            for holder in &self.holders {
                let changed = holder.trust == KeyTrust::KeyChanged;
                let mut h = column![
                    row![
                        ui::body(holder.username.as_str()).width(Fill),
                        ui::pill(trust_title(&holder.trust)),
                    ]
                    .align_y(iced::Center),
                    ui::caption(format!(
                        "{} was made a Recovery admin. Compare this fingerprint with theirs, \
                         then share the recovery key with them.",
                        holder.username
                    )),
                    mono(holder.fingerprint.as_str(), ui::CALLOUT),
                ]
                .spacing(4);
                if changed {
                    h = h.push(ui::error(format!(
                        "{}'s key changed. Halo won't share the recovery key with it.",
                        holder.username
                    )));
                }
                rows.push(
                    h.push(row![
                        space::horizontal(),
                        ui::link_button(
                            "Share",
                            (can && !changed)
                                .then(|| RecoveryMessage::Share(holder.user_id.clone())),
                        ),
                    ])
                    .into(),
                );
            }
            c = c.push(ui::section(Some("Holders to Confirm"), rows, None));
        }

        let mut rows: Vec<Element<'_, RecoveryMessage>> = Vec::new();
        for request in &self.requests {
            let detail = [
                Some(ago(request.created_at)),
                request.device_name.clone(),
                request.ip.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            rows.push(
                row![
                    ui::icon(Icon::UserRound, 18.0).style(ui::secondary_text),
                    column![
                        ui::body(request.username.as_str()),
                        ui::caption(detail),
                        ui::caption(vault_counts(
                            request.recoverable_vaults,
                            request.manager_vaults
                        )),
                    ]
                    .spacing(1)
                    .width(Fill),
                    ui::link_button(
                        "Approve…",
                        can.then(|| RecoveryMessage::AskApprove(request.id.clone())),
                    ),
                    danger_link(
                        "Deny…",
                        can.then(|| RecoveryMessage::AskDeny(request.id.clone())),
                    ),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into(),
            );
        }
        let none = self
            .requests
            .is_empty()
            .then(|| ui::footnote("No open requests").into());
        c = c.push(ui::section(Some("Requests"), rows, none));

        let mut rows = vec![left(secondary(
            "Replace Recovery Key…",
            RecoveryMessage::AskReplace,
        ))];
        let mut footer = column![ui::footnote(
            "If the break-glass code or a holder's device may be lost or exposed."
        )]
        .spacing(4);
        if status.role == RecoveryRole::BreakGlass && self.info.recovery_admin {
            rows.push(left(secondary(
                "Make Me a Holder",
                RecoveryMessage::MakeHolder,
            )));
            footer = footer.push(ui::footnote(
                "Make Me a Holder: you're a Recovery admin waiting for the key. Keep it on \
                 your own key pair, so you won't need the code again.",
            ));
        }
        c.push(ui::section(None, rows, Some(footer.into()))).into()
    }

    fn activity_view(&self) -> Element<'_, RecoveryMessage> {
        let mut c = column![].spacing(ui::SPACE_M);
        let mut rows: Vec<Element<'_, RecoveryMessage>> = Vec::new();
        if !self.activity_loaded && self.error.is_none() {
            c = c.push(ui::footnote("Asking the server…"));
        }
        for item in &self.activity {
            let detail = [
                Some(stamp(item.time)),
                Some(ago(item.time)),
                item.device_name.clone(),
                item.ip.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            rows.push(
                column![ui::body(item.text.as_str()), ui::caption(detail)]
                    .spacing(2)
                    .into(),
            );
        }
        if self.next.is_some() {
            rows.push(left(ui::link_button(
                if self.loading_activity {
                    "Loading…"
                } else {
                    "Load More"
                },
                (!self.loading_activity).then_some(RecoveryMessage::LoadMore),
            )));
        }
        let none = (self.activity_loaded && self.activity.is_empty() && self.error.is_none())
            .then(|| ui::footnote("No recent activity").into());
        c.push(ui::section(None, rows, none)).into()
    }

    fn lost_keys_view(&self) -> Element<'_, RecoveryMessage> {
        if !self.request_loaded && self.error.is_none() {
            return ui::footnote("Asking the server…").into();
        }
        let state = self.request.as_ref().map(|r| r.state);
        if self.waiting() {
            return self.waiting_view();
        }
        let mut c = column![].spacing(ui::SPACE_M);
        if let Some(head) = match state {
            Some(RecoveryRequestState::Denied) => {
                Some("Your recovery request was denied. Contact your administrator.")
            }
            Some(RecoveryRequestState::Cancelled) => Some("You cancelled your recovery request."),
            Some(RecoveryRequestState::Expired) => Some("Your recovery request expired."),
            _ => None,
        } {
            c = c.push(ui::headline(head));
            if state == Some(RecoveryRequestState::Expired) {
                c = c.push(ui::footnote(
                    "Requests expire after 7 days. Ask again to make a new one.",
                ));
            }
        }
        let Mode::NewPassphrase {
            passphrase,
            confirm,
        } = &self.mode
        else {
            return c.into();
        };
        c.push(ui::headline("Lost your passphrase and Recovery Key"))
            .push(ui::footnote(format!(
                "Halo makes you a new key pair and asks a Recovery admin on {} to approve it.",
                self.info.host
            )))
            .push(ui::footnote(
                "Vaults recoverable by admins come back after approval.",
            ))
            .push(ui::footnote(
                "Other shared vaults come back when a Manager re-adds you.",
            ))
            .push(ui::footnote(
                "Saved sign-ins, and vaults with recovery off where nobody else is a Manager, \
                 are lost.",
            ))
            .push(ui::section(
                Some("Choose a new Halo passphrase"),
                vec![
                    field("New Halo passphrase", passphrase, 0).into(),
                    field("Confirm the new passphrase", confirm, 1).into(),
                ],
                Some(
                    ui::footnote(format!(
                        "It unlocks your vaults on {} once a Recovery admin approves your \
                         request.",
                        self.info.host
                    ))
                    .into(),
                ),
            ))
            .push(ui::dialog_buttons(
                None,
                ui::primary_button(
                    if self.busy {
                        "Asking for recovery…"
                    } else if state.is_some() {
                        "Ask Again"
                    } else {
                        "Ask for Recovery"
                    },
                    (!self.busy && !passphrase.is_empty()).then_some(RecoveryMessage::Submit),
                ),
            ))
            .into()
    }

    /// Waiting for a Recovery admin: state, dates, the fingerprint to read out
    /// and each vault as it comes back.
    fn waiting_view(&self) -> Element<'_, RecoveryMessage> {
        let Some(info) = &self.request else {
            return column![].into();
        };
        let open = info.state == RecoveryRequestState::Open;
        let mut c = column![
            ui::headline(if open {
                "Waiting for a Recovery admin"
            } else {
                "Recovery approved"
            }),
            ui::footnote(if open {
                "A Recovery admin will check with you in person or by phone before approving. \
                 If your passphrase turns up, cancel the request."
            } else {
                "Your new keys are ready. Vaults recoverable by admins come back one by one; \
                 other shared vaults come back when a Manager re-adds you."
            }),
        ]
        .spacing(ui::SPACE_M);
        let mut dates: Vec<Element<'_, RecoveryMessage>> =
            vec![ui::form_row("Asked", ui::caption(stamp(info.created_at)))];
        if open {
            dates.push(ui::form_row("Expires", ui::caption(stamp(info.expires_at))));
        }
        c = c.push(ui::section(None, dates, None));
        if open {
            if let Some(fingerprint) = &info.fingerprint {
                c = c.push(ui::section(
                    Some("Your new key"),
                    vec![mono(fingerprint.as_str(), ui::CALLOUT)],
                    Some(
                        ui::footnote("The Recovery admin compares it with you before approving.")
                            .into(),
                    ),
                ));
            }
        }
        if !info.vaults.is_empty() {
            let names = self.registry.vaults();
            let mut rows: Vec<Element<'_, RecoveryMessage>> = Vec::new();
            for v in &info.vaults {
                let name = v
                    .entry_id
                    .as_ref()
                    .and_then(|id| names.iter().find(|e| &e.id == id))
                    .map_or_else(
                        || format!("Vault {}", &v.vault_id[..8.min(v.vault_id.len())]),
                        |e| e.name.clone(),
                    );
                let status = match v.state {
                    RequestVaultState::Recovered => "Recovered".to_owned(),
                    RequestVaultState::WaitingForHolder => "Waiting for a Recovery admin".into(),
                    RequestVaultState::WaitingForManager => {
                        format!("Waiting for a Manager of {name}")
                    }
                };
                rows.push(
                    column![ui::body(name), ui::caption(status)]
                        .spacing(2)
                        .into(),
                );
            }
            c = c.push(ui::section(Some("Vaults"), rows, None));
        }
        let check = ui::secondary_button(
            "Check Again",
            (!self.loading_request).then_some(RecoveryMessage::Check),
        );
        let actions = if open {
            buttons(
                Some(check),
                ui::push("Cancel Request")
                    .style(ui::destructive)
                    .on_press_maybe((!self.busy).then_some(RecoveryMessage::AskCancel)),
            )
        } else {
            buttons(None, check)
        };
        c.push(actions).into()
    }
}

/// Right-aligned buttons with the default last, as `ui::dialog_buttons`, for
/// buttons that can be disabled while a call runs.
fn buttons<'a>(
    cancel: Option<iced::widget::Button<'a, RecoveryMessage>>,
    default: iced::widget::Button<'a, RecoveryMessage>,
) -> Element<'a, RecoveryMessage> {
    let mut r = row![space::horizontal()]
        .spacing(ui::SPACE_S)
        .align_y(iced::Center);
    if let Some(c) = cancel {
        r = r.push(c);
    }
    r.push(default).into()
}

/// A button on its own row, left-aligned.
fn left<'a>(b: iced::widget::Button<'a, RecoveryMessage>) -> Element<'a, RecoveryMessage> {
    row![b, space::horizontal()].into()
}

/// A red inline action.
pub(crate) fn danger_link<'a, M: Clone + 'a>(
    label: &'static str,
    on_press: Option<M>,
) -> iced::widget::Button<'a, M> {
    button(text(label).size(ui::CALLOUT))
        .padding(0)
        .style(|theme: &Theme, status| button::Style {
            text_color: match status {
                button::Status::Disabled => ui::tertiary(theme),
                _ => theme.palette().danger,
            },
            ..ui::link(theme, status)
        })
        .on_press_maybe(on_press)
}

/// A caution line: a warning triangle and the text.
pub(crate) fn warning_row<'a, M: 'a>(s: String) -> Element<'a, M> {
    row![
        ui::icon(Icon::TriangleAlert, ui::CALLOUT).style(|t: &Theme| text::Style {
            color: Some(ui::tone_color(t, ui::Tone::Attention)),
        }),
        ui::footnote(s).style(ui::tone_text(ui::Tone::Attention)),
    ]
    .spacing(6)
    .align_y(iced::Center)
    .into()
}

/// A key or code in a monospaced box.
pub(crate) fn mono<'a, M: 'a>(s: impl text::IntoFragment<'a>, size: f32) -> Element<'a, M> {
    container(text(s).size(size).font(Font::MONOSPACE))
        .padding([4, 8])
        .style(ui::code_style)
        .into()
}

/// The core wipes the new passphrase after requesting recovery.
fn ask(server: &ServerAccount, passphrase: String) -> Asked {
    match server.request_recovery(passphrase) {
        Ok(code) => Asked::Code(Secret(code)),
        Err(HaloError::Failed {
            kind: ErrorKind::RecoveryRequestPending,
            ..
        }) => Asked::Pending,
        Err(e) => Asked::Failed(e.to_string()),
    }
}

type Page = (Vec<ActivityItem>, Option<u64>);

fn read_activity(server: &ServerAccount, before: Option<u64>) -> Result<Page, String> {
    server
        .account_activity(before)
        .map(|page| (page.items, page.next))
        .map_err(|e| e.to_string())
}

fn read_admin(server: &ServerAccount) -> Result<AdminRead, String> {
    let status = server.recovery_status().map_err(|e| e.to_string())?;
    let holds_key = matches!(status.role, RecoveryRole::Holder | RecoveryRole::BreakGlass);
    let (requests, holders) = if status.set_up && holds_key {
        (
            server.recovery_requests().map_err(|e| e.to_string())?,
            server.waiting_holders().map_err(|e| e.to_string())?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(AdminRead {
        status,
        requests,
        holders,
    })
}

/// Reads the user's request. Once it was approved that adopts the new key
/// pair, and the first read after carries its private key: saved here, at
/// once, and wiped. Then each recovered vault this device has is opened.
fn read_and_adopt(
    registry: &Arc<VaultRegistry>,
    server: &ServerAccount,
    keys: KeyStore,
) -> Result<Read, String> {
    let mut info = server
        .recovery_request_status()
        .map_err(|e| e.to_string())?;
    let mut changed = false;
    let mut saved = true;
    if let Some(handoff) = info.as_mut().and_then(|i| i.private_key.take()) {
        let mut handoff = handoff;
        let id = server.info().account_id;
        saved = keys
            .save_item(&keys::server_key(&id), &handoff.bytes)
            .is_ok();
        handoff.zeroize();
        changed = true;
    }
    let mut notice = None;
    if let Some(request) = info
        .as_ref()
        .filter(|i| i.state == RecoveryRequestState::Approved)
    {
        let (mut back, mut failures) = (0usize, Vec::new());
        for vault in &request.vaults {
            let (RequestVaultState::Recovered, Some(entry)) = (vault.state, &vault.entry_id) else {
                continue;
            };
            let locked = match registry.core(entry.clone()) {
                Ok(core) => core.state() == VaultState::Locked,
                Err(_) => continue,
            };
            if !locked {
                back += 1;
                continue;
            }
            match server.unlock_vault(entry.clone()) {
                Ok(mut key) => {
                    key.zeroize();
                    if let Ok(core) = registry.core(entry.clone()) {
                        let _ = core.snapshot_if_due();
                    }
                    back += 1;
                    changed = true;
                }
                Err(e) => failures.push(format!("Couldn't open a recovered vault: {e}")),
            }
        }
        if changed || !saved {
            let mut text = match back {
                0 => "Your account was recovered.".to_owned(),
                1 => "Your account was recovered: 1 vault is back.".to_owned(),
                n => format!("Your account was recovered: {n} vaults are back."),
            };
            if !saved {
                text = format!("{text} {KEY_NOT_SAVED}");
            }
            for f in failures {
                text = format!("{text} {f}");
            }
            notice = Some(text);
        }
    }
    Ok(Read {
        info,
        notice,
        changed,
    })
}

/// After an admin approved this user's recovery request: adopts the new key
/// pair on this device (inside `recovery_request_status`), saves its private
/// key with `keys` the one time it's handed out, and opens the recovered
/// vaults this device has. Returns a notice for the user, if there is one.
///
/// Blocking: call it off the UI thread. The app calls it on
/// `Event::RecoveryRequest { state: Approved, .. }` and when the account's key
/// pair just unlocked while its `recovery_request` is `Approved`.
pub fn adopt_approved(
    registry: &Arc<VaultRegistry>,
    server: &ServerAccount,
    keys: KeyStore,
) -> Result<Option<String>, String> {
    read_and_adopt(registry, server, keys).map(|read| read.notice)
}

fn field<'a>(
    placeholder: &'static str,
    value: &'a str,
    i: usize,
) -> iced::widget::TextInput<'a, RecoveryMessage> {
    ui::field(placeholder, value)
        .secure(true)
        .on_input(move |s| RecoveryMessage::Field(i, s))
        .on_submit(RecoveryMessage::Submit)
}

fn role_title(role: RecoveryRole) -> Option<&'static str> {
    match role {
        RecoveryRole::None => None,
        RecoveryRole::Waiting => Some("Waiting for a holder"),
        RecoveryRole::Holder => Some("Holder"),
        RecoveryRole::BreakGlass => Some("Break-glass session"),
    }
}

fn trust_title(trust: &KeyTrust) -> String {
    match trust {
        KeyTrust::New => "New".into(),
        KeyTrust::Verified => "Verified".into(),
        KeyTrust::KeyChanged => "Key changed".into(),
        KeyTrust::KeysReset { at } => format!("Keys reset {}", day(*at)),
    }
}

/// "2 recoverable, 1 needs a Manager".
fn vault_counts(recoverable: u32, manager: u32) -> String {
    let verb = if manager == 1 { "needs" } else { "need" };
    format!("{recoverable} recoverable, {manager} {verb} a Manager")
}

#[cfg(test)]
mod tests {
    use halo_ffi::{ServerSignIn, VaultKind};
    use halo_server_testserver::{
        break_glass_code, next_code_for, TestHaloServer, BEA, CY, PASSPHRASE, PASSWORD,
    };

    use super::*;
    use crate::server::{sign_in, unlock_key_pair, SignInStep};
    use crate::worker::blocking as off;

    /// One user's device: its own registry, signed in with the key pair open.
    struct Device {
        registry: Arc<VaultRegistry>,
        account: Arc<ServerAccount>,
        _dir: tempfile::TempDir,
    }

    async fn device(server: &TestHaloServer, name: &str) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let request = ServerSignIn {
            url: server.url(),
            username: name.into(),
            password: PASSWORD.into(),
            totp: next_code_for(&server.state, name).await.unwrap(),
            device_name: "test".into(),
            platform: "Linux".into(),
        };
        let r = registry.clone();
        let step = off(move || sign_in(r, request, false)).await.unwrap();
        let SignInStep::SignedIn(account, has_key_pair) = step else {
            panic!("signed in");
        };
        assert!(has_key_pair, "the seeded users have key pairs");
        let (r, a) = (registry.clone(), account.clone());
        let opened =
            off(move || unlock_key_pair(&r, &a, KeyStore::Off, PASSPHRASE.into(), false)).await;
        assert_eq!(opened, Ok(None));
        Device {
            registry,
            account,
            _dir: dir,
        }
    }

    fn pane(d: &Device, section: Section) -> RecoveryPane {
        RecoveryPane::open(
            d.registry.clone(),
            d.account.clone(),
            KeyStore::Off,
            section,
        )
        .0
    }

    /// Loads the admin page the way its task does.
    async fn load_admin(pane: &mut RecoveryPane, d: &Device) {
        pane.loading_admin = true;
        let a = d.account.clone();
        let read = off(move || read_admin(&a)).await;
        let _ = pane.update(RecoveryMessage::AdminRead(read));
    }

    /// Reads the request the way the lost-keys page's task does.
    async fn load_request(pane: &mut RecoveryPane, d: &Device) -> Outcome {
        pane.loading_request = true;
        let (r, a) = (d.registry.clone(), d.account.clone());
        let read = off(move || read_and_adopt(&r, &a, KeyStore::Off)).await;
        pane.update(RecoveryMessage::RequestRead(read)).1
    }

    fn state(pane: &RecoveryPane) -> Option<RecoveryRequestState> {
        pane.request.as_ref().map(|r| r.state)
    }

    /// `d` asks for recovery through the page: both passphrases typed, then the
    /// code shown and saved.
    async fn asks(pane: &mut RecoveryPane, d: &Device) {
        let _ = pane.update(RecoveryMessage::Field(0, "new halo passphrase".into()));
        let _ = pane.update(RecoveryMessage::Field(1, "new halo passphrase".into()));
        let _ = pane.update(RecoveryMessage::Submit);
        assert!(pane.busy, "the request runs");
        let a = d.account.clone();
        let asked = off(move || ask(&a, "new halo passphrase".into())).await;
        let _ = pane.update(RecoveryMessage::Asked(asked));
        let Mode::RecoveryKey(code) = &pane.mode else {
            panic!("the new Recovery Key is shown: {:?}", pane.error);
        };
        assert!(!code.is_empty());
        assert!(!pane.busy);
        let _ = pane.update(RecoveryMessage::Back);
        assert!(matches!(pane.mode, Mode::NewPassphrase { .. }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn activity_loads_for_a_signed_in_account() {
        let server = TestHaloServer::start(0).await.unwrap();
        let bea = device(&server, BEA).await;
        let mut pane = pane(&bea, Section::Activity);
        assert_eq!(pane.account, bea.account.info().account_id);
        pane.loading_activity = true;
        let a = bea.account.clone();
        let page = off(move || read_activity(&a, None)).await;
        let _ = pane.update(RecoveryMessage::ActivityRead {
            replacing: true,
            result: page,
        });
        assert!(pane.activity_loaded);
        assert_eq!(pane.error, None);
        assert!(!pane.activity.is_empty(), "signing in is activity");
        let _ = pane.view();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_recovery_admin_sees_the_status_set_up() {
        let server = TestHaloServer::start(0).await.unwrap();
        let cy = device(&server, CY).await;
        assert!(cy.account.info().recovery_admin);
        let mut pane = pane(&cy, Section::Admin);
        load_admin(&mut pane, &cy).await;
        assert_eq!(pane.error, None);
        let status = pane.status.as_ref().expect("the status");
        assert!(status.set_up);
        assert_eq!(status.role, RecoveryRole::Holder);
        assert!(!status.key_changed);
        assert!(pane.qr.is_some(), "the fingerprint has a QR code");
        assert!(pane.requests.is_empty());
        let _ = pane.view();

        // Replacing the key asks first, then shows the new code to type back.
        let _ = pane.update(RecoveryMessage::AskReplace);
        assert!(matches!(pane.mode, Mode::ConfirmReplace));
        let _ = pane.update(RecoveryMessage::Back);
        assert!(matches!(pane.mode, Mode::None));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn someone_who_isnt_a_recovery_admin_can_only_use_the_break_glass_code() {
        let server = TestHaloServer::start(0).await.unwrap();
        let bea = device(&server, BEA).await;
        let mut pane = pane(&bea, Section::Admin);
        load_admin(&mut pane, &bea).await;
        assert_eq!(pane.error, None);
        let status = pane.status.as_ref().expect("the status");
        assert!(status.set_up);
        assert_eq!(status.role, RecoveryRole::None);
        assert!(pane.requests.is_empty() && pane.holders.is_empty());
        let _ = pane.view();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_break_glass_code_is_checked_and_a_wrong_one_can_be_retyped() {
        let server = TestHaloServer::start(0).await.unwrap();
        let cy = device(&server, CY).await;
        let mut pane = pane(&cy, Section::Admin);
        let _ = pane.update(RecoveryMessage::AskBreakGlass);
        let _ = pane.update(RecoveryMessage::Field(0, "WRONG-CODE".into()));
        let _ = pane.update(RecoveryMessage::Submit);
        let a = cy.account.clone();
        let wrong = off(move || {
            a.use_break_glass_code("WRONG-CODE".into())
                .map_err(|e| e.to_string())
        })
        .await;
        let _ = pane.update(RecoveryMessage::BreakGlassUsed(wrong));
        let Mode::UseBreakGlass { error, .. } = &pane.mode else {
            panic!("the form stays");
        };
        assert!(error.is_some());

        let _ = pane.update(RecoveryMessage::Field(0, break_glass_code()));
        let _ = pane.update(RecoveryMessage::Submit);
        let a = cy.account.clone();
        let code = break_glass_code();
        let used = off(move || a.use_break_glass_code(code).map_err(|e| e.to_string())).await;
        let _ = pane.update(RecoveryMessage::BreakGlassUsed(used));
        assert!(matches!(pane.mode, Mode::None));
        assert!(pane.notice.is_some());
    }

    /// bea asks, cy approves, bea adopts: the whole loop, with a vault that
    /// comes back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_is_approved_and_the_requester_adopts_the_keys() {
        let server = TestHaloServer::start(0).await.unwrap();
        let bea = device(&server, BEA).await;
        let cy = device(&server, CY).await;

        // A vault of bea's, which an admin can recover.
        let a = bea.account.clone();
        let entry = off(move || a.create_vault("Shared".into())).await.unwrap();
        assert!(matches!(entry.kind, VaultKind::Server { .. }));
        let core = bea.registry.core(entry.id.clone()).unwrap();

        // Nothing asked yet: the lost-keys page offers the form.
        let mut mine = pane(&bea, Section::LostKeys);
        load_request(&mut mine, &bea).await;
        assert!(mine.request.is_none());
        let _ = mine.view();
        asks(&mut mine, &bea).await;
        let _ = load_request(&mut mine, &bea).await;
        assert_eq!(state(&mine), Some(RecoveryRequestState::Open));
        assert!(mine.waiting());
        let fingerprint = mine.request.as_ref().unwrap().fingerprint.clone();
        assert!(
            fingerprint.is_some(),
            "the new keys' fingerprint to read out"
        );
        let _ = mine.view();

        // The poll is armed once, and a stranger's timer does nothing.
        let _ = mine.arm();
        assert!(mine.poll_armed);
        let _ = mine.update(RecoveryMessage::Poll(mine.id + 1));
        assert!(mine.poll_armed);
        let _ = mine.update(RecoveryMessage::Poll(mine.id));

        // cy sees it, with the fingerprint to compare, and approves it.
        let mut admin = pane(&cy, Section::Admin);
        load_admin(&mut admin, &cy).await;
        assert_eq!(admin.requests.len(), 1);
        let request = admin.requests[0].clone();
        assert_eq!(request.username, BEA);
        assert_eq!(Some(request.fingerprint.clone()), fingerprint);
        let _ = admin.view();

        // An id that isn't in the list isn't approved.
        let _ = admin.update(RecoveryMessage::AskApprove("nope".into()));
        let _ = admin.update(RecoveryMessage::Submit);
        assert!(admin.error.is_some());
        assert!(!admin.busy);

        let _ = admin.update(RecoveryMessage::AskApprove(request.id.clone()));
        assert!(matches!(admin.mode, Mode::ConfirmApprove(_)));
        let _ = admin.view();
        let _ = admin.update(RecoveryMessage::Submit);
        assert_eq!(admin.approving.as_deref(), Some(request.id.as_str()));
        let (a, id) = (cy.account.clone(), request.id.clone());
        let approved = off(move || a.approve_recovery_request(id).map_err(|e| e.to_string())).await;
        assert_eq!(approved, Ok(()), "approved");
        let _ = admin.update(RecoveryMessage::Decided {
            id: request.id.clone(),
            approved: true,
            result: approved,
        });
        assert!(admin.requests.is_empty());
        assert!(admin.approving.is_none());
        assert!(admin.notice.as_deref().is_some_and(|n| n.contains(BEA)));

        // bea's device adopts the new keys and opens the recovered vault.
        // (Locking the key pair here would forget the adopted keys, as it
        // does in the core: the app never locks between approval and adoption.)
        core.lock();
        let (r, a) = (bea.registry.clone(), bea.account.clone());
        let notice = off(move || adopt_approved(&r, &a, KeyStore::Off)).await;
        let notice = notice.unwrap().expect("a notice");
        assert!(notice.starts_with("Your account was recovered"), "{notice}");
        assert!(bea.account.info().key_pair_unlocked);
        assert_eq!(core.state(), VaultState::Unlocked, "{notice}");
        assert!(notice.contains("1 vault is back"), "{notice}");

        // Once adopted there is nothing new to say.
        let (r, a) = (bea.registry.clone(), bea.account.clone());
        let again = off(move || adopt_approved(&r, &a, KeyStore::Off)).await;
        assert_eq!(again, Ok(None));

        // The page shows it and tells the app something changed.
        let outcome = load_request(&mut mine, &bea).await;
        assert_eq!(state(&mine), Some(RecoveryRequestState::Approved));
        assert!(matches!(outcome, Outcome::Changed));
        let _ = mine.view();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_can_be_cancelled_and_asked_again() {
        let server = TestHaloServer::start(0).await.unwrap();
        let bea = device(&server, BEA).await;
        let mut mine = pane(&bea, Section::LostKeys);
        load_request(&mut mine, &bea).await;
        asks(&mut mine, &bea).await;
        load_request(&mut mine, &bea).await;
        assert_eq!(state(&mine), Some(RecoveryRequestState::Open));

        // Asking while one is open shows that one.
        let a = bea.account.clone();
        let again = off(move || ask(&a, "another passphrase".into())).await;
        assert!(matches!(again, Asked::Pending));

        // Cancel asks first.
        let _ = mine.update(RecoveryMessage::AskCancel);
        assert!(matches!(mine.mode, Mode::ConfirmCancel));
        let _ = mine.view();
        let _ = mine.update(RecoveryMessage::Back);
        assert!(matches!(mine.mode, Mode::NewPassphrase { .. }));
        let _ = mine.update(RecoveryMessage::AskCancel);
        let _ = mine.update(RecoveryMessage::Submit);
        assert!(mine.busy);
        let a = bea.account.clone();
        let cancelled = off(move || a.cancel_recovery_request().map_err(|e| e.to_string())).await;
        assert_eq!(cancelled, Ok(()));
        let _ = mine.update(RecoveryMessage::Cancelled(cancelled));
        assert!(!mine.busy);
        load_request(&mut mine, &bea).await;
        assert_eq!(state(&mine), Some(RecoveryRequestState::Cancelled));
        assert!(!mine.waiting());
        // The form to ask again is back, and no timer is armed.
        assert!(matches!(mine.mode, Mode::NewPassphrase { .. }));
        let _ = mine.update(RecoveryMessage::Poll(mine.id));
        assert!(!mine.poll_armed);
        let _ = mine.view();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn denying_a_request_takes_it_off_the_list() {
        let server = TestHaloServer::start(0).await.unwrap();
        let bea = device(&server, BEA).await;
        let cy = device(&server, CY).await;
        let mut mine = pane(&bea, Section::LostKeys);
        asks(&mut mine, &bea).await;

        let mut admin = pane(&cy, Section::Admin);
        load_admin(&mut admin, &cy).await;
        let id = admin.requests[0].id.clone();
        let _ = admin.update(RecoveryMessage::AskDeny(id.clone()));
        let _ = admin.update(RecoveryMessage::Submit);
        let (a, i) = (cy.account.clone(), id.clone());
        let denied = off(move || a.deny_recovery_request(i).map_err(|e| e.to_string())).await;
        let _ = admin.update(RecoveryMessage::Decided {
            id,
            approved: false,
            result: denied,
        });
        assert!(admin.requests.is_empty());
        assert!(admin.error.is_none());
        load_request(&mut mine, &bea).await;
        assert_eq!(state(&mine), Some(RecoveryRequestState::Denied));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_that_stood_with_a_refused_vault_is_a_warning() {
        let server = TestHaloServer::start(0).await.unwrap();
        let cy = device(&server, CY).await;
        let mut admin = pane(&cy, Section::Admin);
        admin.requests = vec![RecoveryRequestView {
            id: "r1".into(),
            username: "bea".into(),
            created_at: 0,
            device_name: None,
            ip: None,
            fingerprint: "11111".into(),
            recoverable_vaults: 1,
            manager_vaults: 0,
        }];
        let _ = admin.update(RecoveryMessage::Decided {
            id: "r1".into(),
            approved: true,
            result: Err(format!("{APPROVED_BUT} Shared's copy didn't check out.")),
        });
        assert!(admin.requests.is_empty(), "not offered again");
        assert!(admin.warning.is_some());
        assert!(admin.error.is_none());
    }

    #[test]
    fn vault_counts_read_plainly() {
        assert_eq!(vault_counts(2, 1), "2 recoverable, 1 needs a Manager");
        assert_eq!(vault_counts(0, 2), "0 recoverable, 2 need a Manager");
    }

    #[test]
    fn secrets_are_never_printed() {
        let asked = Asked::Code(Secret("SECRET-CODE".into()));
        assert!(!format!("{asked:?}").contains("SECRET"));
    }
}

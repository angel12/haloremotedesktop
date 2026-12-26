//! The window: Welcome (first vault), the Recovery Key, and the main view with the
//! vault sidebar, a Library pane and one tab per open connection.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use halo_ffi::{
    FieldInput, FieldValue, HaloCore, NodeKindTag, NodeRow, Position, ProtocolTag,
    ProxmoxGuestRecord, RecoveryRequestState, Target, VaultAccess, VaultEntry, VaultKind,
    VaultRegistry, VaultState,
};
use iced::widget::{
    button, column, container, pick_list, row, scrollable, space, text, text_input,
};
use iced::{Element, Fill, Font, Subscription, Task};
use zeroize::{Zeroize, Zeroizing};

use crate::credentials::{self, CredentialsMessage, CredentialsPane};
use crate::display::DisplaySettings;
use crate::guests::{self, GuestMessage, GuestPicker, Outcome};
use crate::inspector::{self, Inspector, InspectorMessage};
use crate::keys::KeyStore;
use crate::layout::Layout;
use crate::library::{self, MoveMessage, MovePane, TrashMessage, TrashPane};
use crate::members::{self, MembersMessage, MembersPane};
use crate::recovery::{self, RecoveryMessage, RecoveryPane};
use crate::restore::{self, SavedTab};
use crate::server::{self, Events, Server, ServerMessage, ServerPane};
use crate::settings::Settings;
use crate::shortcuts::Shortcut;
use crate::tabs::{self, Tab, TabMessage};
use crate::ui::{self, Icon};
use crate::vault::{self, VaultMessage, VaultPane};
use crate::worker::blocking;

/// The unlock sheet's passphrase or Recovery Key field, focused when it opens.
const UNLOCK_FIELD: &str = "unlock-secret";

pub(crate) const PROTOCOLS: [ProtocolTag; 6] = [
    ProtocolTag::Ssh,
    ProtocolTag::Rdp,
    ProtocolTag::Vnc,
    ProtocolTag::ScreenSharing,
    ProtocolTag::Proxmox,
    ProtocolTag::PiKvm,
];

pub(crate) fn protocol_name(p: ProtocolTag) -> &'static str {
    match p {
        ProtocolTag::Ssh => "SSH",
        ProtocolTag::Rdp => "RDP",
        ProtocolTag::Vnc => "VNC",
        ProtocolTag::ScreenSharing => "Screen Sharing",
        ProtocolTag::Proxmox => "Proxmox VE",
        ProtocolTag::PiKvm => "GL.iNet / PiKVM",
    }
}

fn key_not_saved(reason: &str) -> String {
    format!(
        "Halo couldn't save this vault's key in the system keyring, so it will ask for \
         your passphrase next time ({reason})."
    )
}

pub struct App {
    root: PathBuf,
    settings: Settings,
    /// False when `HALO_NO_KEYRING` is set.
    keyring_available: bool,
    registry: Option<Arc<VaultRegistry>>,
    vaults: Vec<Vault>,
    screen: Screen,
    /// A lock interrupts the one-time display. Resume only after its owner unlocks.
    pending_codes: HashMap<KeyOwner, Zeroizing<String>>,
    pane: Pane,
    pane_generation: u64,
    tabs: Vec<Tab>,
    /// The window's size in logical pixels and its scale factor, for sizing a
    /// remote desktop before its tab is laid out.
    window: iced::Size,
    scale: f32,
    /// The tab on show; `None` is the Library.
    active: Option<u64>,
    next_tab: u64,
    busy: bool,
    notice: Option<String>,
    /// The sidebar's search text, and its hits in each unlocked vault.
    search: String,
    hits: Vec<(String, halo_ffi::SearchHit)>,
    /// The last keyboard or mouse use, for auto-lock.
    last_activity: std::time::Instant,
    servers: Vec<Server>,
    /// What the core reports from its threads (sync status, pulled changes).
    events: Events,
    /// Tabs from the last launch, not connected yet: (tab id, what it was).
    waiting: Vec<(u64, SavedTab)>,
    full_screen: bool,
    /// The monitor's size in logical pixels, for RDP's "match the display".
    monitor: Option<iced::Size>,
    /// The system's light or dark appearance.
    mode: iced::theme::Mode,
    /// While a sheet is up: the detail it covers (a computer, Trash), shown
    /// again when the sheet closes.
    behind: Option<Pane>,
    /// The inspector column, editing the selected computer or folder.
    inspector: Option<Inspector>,
    show_inspector: bool,
    /// The screen's layout as last saved; vaults take theirs as they load.
    layout: Layout,
    /// Vaults that have taken their saved layout.
    laid_out: HashSet<String>,
}

struct Vault {
    entry: VaultEntry,
    core: Option<Arc<HaloCore>>,
    state: VaultState,
    /// Why the core couldn't be opened.
    error: Option<String>,
    collapsed: bool,
    expanded: HashSet<String>,
    /// Loaded children, keyed by parent (`None`: the top level). Empty while locked.
    rows: HashMap<Option<String>, Vec<NodeRow>>,
    favorites: Vec<NodeRow>,
    trash_count: usize,
    /// A shared server vault's role and scope for this user (`None`: full
    /// access, as for every vault that isn't shared).
    access: Option<VaultAccess>,
    /// A key rotation this device runs: (done, total).
    rotation: Option<(u32, u32)>,
    /// People this device is adding from directory groups.
    adding: u32,
    /// The server's changed recovery key, waiting for a Manager to trust it.
    recovery_key: Option<String>,
}

impl Vault {
    fn new(entry: VaultEntry, core: Option<Arc<HaloCore>>, error: Option<String>) -> Self {
        let mut vault = Self {
            entry,
            core,
            state: VaultState::Failed,
            error,
            collapsed: false,
            expanded: HashSet::new(),
            rows: HashMap::new(),
            favorites: Vec::new(),
            trash_count: 0,
            access: None,
            rotation: None,
            adding: 0,
            recovery_key: None,
        };
        if let Err(e) = vault.reload() {
            vault.error = Some(e);
        }
        vault
    }

    fn is_server(&self) -> bool {
        matches!(self.entry.kind, VaultKind::Server { .. })
    }

    /// Whether this user may change the vault's computers and folders.
    fn can_edit(&self) -> bool {
        self.access.as_ref().is_none_or(|a| a.can_edit)
    }

    fn unlocked_core(&self) -> Option<&Arc<HaloCore>> {
        self.core
            .as_ref()
            .filter(|_| self.state == VaultState::Unlocked)
    }

    /// Reads the core's state and the visible part of its tree again.
    fn reload(&mut self) -> Result<(), String> {
        self.state = self
            .core
            .as_ref()
            .map_or(VaultState::Failed, |core| core.state());
        self.rows.clear();
        self.favorites.clear();
        self.trash_count = 0;
        self.access = self.unlocked_core().and_then(|core| core.access());
        // Open folders stay open while locked (they're saved for the next launch).
        let Some(core) = self.unlocked_core().cloned() else {
            return Ok(());
        };
        self.favorites = core.favorites().map_err(|e| e.to_string())?;
        self.trash_count = core.trash().map_or(0, |t| t.len());
        let mut pending = vec![None];
        while let Some(parent) = pending.pop() {
            let children = core.children(parent.clone()).map_err(|e| e.to_string())?;
            pending.extend(
                children
                    .iter()
                    .filter(|r| r.kind == NodeKindTag::Folder && self.expanded.contains(&r.id))
                    .map(|r| Some(r.id.clone())),
            );
            self.rows.insert(parent, children);
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum KeyOwner {
    Vault(String),
    Account(String),
    Backup { vault: String, path: String },
}

enum Screen {
    Loading,
    /// The root folder couldn't be opened.
    Fatal(String),
    Create(CreateForm),
    RecoveryKey(KeyOwner),
    Main,
}

struct CreateForm {
    name: String,
    passphrase: String,
    confirm: String,
    /// False when it's the first vault: there's nothing to cancel back to.
    cancellable: bool,
}

impl CreateForm {
    fn new(name: &str, cancellable: bool) -> Self {
        Self {
            name: name.into(),
            passphrase: String::new(),
            confirm: String::new(),
            cancellable,
        }
    }
}

impl Drop for CreateForm {
    fn drop(&mut self) {
        self.passphrase.zeroize();
        self.confirm.zeroize();
    }
}

enum Pane {
    Empty,
    Settings,
    Unlock {
        vault: String,
        secret: String,
        recovery: bool,
    },
    Node {
        vault: String,
        row: NodeRow,
        /// Per connection id: what the details show beyond the row.
        endpoints: HashMap<String, EndpointInfo>,
    },
    Guests(GuestPicker),
    Credentials(CredentialsPane),
    Trash(TrashPane),
    Move(MovePane),
    Vault(VaultPane),
    Server(ServerPane),
    Members(MembersPane),
    Recovery(RecoveryPane),
    NewFolder {
        vault: String,
        parent: Option<String>,
        name: String,
    },
    NewHost {
        vault: String,
        parent: Option<String>,
        name: String,
        address: String,
        protocols: Vec<ProtocolTag>,
        /// Empty: each connection's default port.
        port: String,
    },
}

impl Pane {
    /// Shown as a sheet over the window rather than in the detail column.
    fn is_sheet(&self) -> bool {
        !matches!(self, Pane::Empty | Pane::Node { .. } | Pane::Trash(_))
    }

    fn vault(&self) -> Option<&str> {
        match self {
            Pane::Empty | Pane::Settings => None,
            Pane::Unlock { vault, .. }
            | Pane::Node { vault, .. }
            | Pane::NewFolder { vault, .. }
            | Pane::NewHost { vault, .. } => Some(vault),
            Pane::Guests(picker) => Some(&picker.vault),
            Pane::Credentials(p) => Some(&p.vault),
            Pane::Trash(p) => Some(&p.vault),
            Pane::Move(p) => Some(&p.vault),
            Pane::Vault(p) => Some(&p.vault),
            Pane::Members(p) => Some(&p.vault),
            Pane::Server(_) | Pane::Recovery(_) => None,
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        if let Pane::Unlock { secret, .. } = self {
            secret.zeroize();
        }
    }
}

/// One registered vault after startup tried its saved key.
#[derive(Clone)]
pub struct Opened {
    entry: VaultEntry,
    core: Result<Arc<HaloCore>, String>,
    notice: Option<String>,
}

#[derive(Clone)]
pub struct Created {
    entry: VaultEntry,
    core: Arc<HaloCore>,
    code: String,
    key_error: Option<String>,
}

#[derive(Clone)]
pub enum Message {
    Loaded(Result<Loaded, String>),
    Core(server::Event),
    SignInServer,
    OpenServer(String),
    Server(ServerMessage),
    /// Asynchronous pane result with the originating instance and account or vault.
    PaneResult(u64, Option<String>, Box<Message>),
    /// A shared server vault's Members page.
    OpenMembers(String),
    Members(MembersMessage),
    Recovery(RecoveryMessage),
    /// An approved recovery was adopted: a notice, if any.
    RecoveryAdopted(String, Result<Option<String>, String>),
    /// Members of a vault (its entry id) whose keys an admin reset, waiting
    /// for a Manager to re-add or remove them.
    PendingRecovers(String, usize),
    /// Nothing to do (a background check found nothing).
    Ignore,
    /// The system switched between light and dark appearance.
    Appearance(iced::theme::Mode),
    DismissNotice,
    // Creating a vault.
    NewVault,
    CreateName(String),
    CreatePassphrase(String),
    CreateConfirm(String),
    CreateSubmit,
    CreateCancel,
    Created(Result<Created, String>),
    CopyRecoveryKey,
    RecoveryKeySaved,
    // The sidebar.
    VaultClicked(String),
    ToggleFolder {
        vault: String,
        id: String,
    },
    SelectNode {
        vault: String,
        id: String,
    },
    NewFolder(String),
    NewHost(String),
    LockAll,
    OpenSettings,
    // Settings.
    RememberKeys(bool),
    KeysForgotten(Result<(), String>),
    // Unlocking.
    UnlockSecret(String),
    UnlockUseRecovery(bool),
    UnlockSubmit,
    Unlocked {
        vault: String,
        result: Result<Option<String>, String>,
    },
    // The new folder and new computer forms.
    FormName(String),
    FormAddress(String),
    FormPort(String),
    FormProtocol(ProtocolTag, bool),
    FormSubmit,
    FormCancel,
    Trash {
        vault: String,
        id: String,
    },
    // Tabs.
    Connect {
        vault: String,
        host: String,
        endpoint: String,
        host_name: String,
        protocol: ProtocolTag,
    },
    Monitor(Option<iced::Size>),
    /// Connect a tab from the last launch.
    SelectWaiting(u64),
    CloseWaiting(u64),
    Shortcut(Shortcut),
    /// Whether the network is up, when that changes.
    Network(bool),
    WindowSize(iced::Size),
    /// The window's mode, read back after a resize: the compositor can leave
    /// full screen on its own (another window focused, a shortcut).
    WindowMode(iced::window::Mode),
    Scale(f32),
    /// Open the guest picker for a Proxmox connection.
    ChooseGuest {
        vault: String,
        host: String,
        endpoint: String,
    },
    Guests(GuestMessage),
    /// Show or hide the inspector column (Ctrl+Alt+I).
    ToggleInspector,
    /// An entry chosen from the top bar's ⋯ menu.
    TopMenu(MenuEntry),
    EditNode {
        vault: String,
        id: String,
    },
    MoveNode {
        vault: String,
        id: String,
    },
    Favorite {
        vault: String,
        id: String,
        on: bool,
    },
    OpenCredentials(String),
    OpenTrash(String),
    OpenVault(String),
    ToggleVault(String),
    Search(String),
    Inspector(InspectorMessage),
    Credentials(CredentialsMessage),
    TrashPane(TrashMessage),
    Move(MoveMessage),
    VaultPane(VaultMessage),
    AutoLock(u32),
    /// The user pressed a key, clicked or scrolled.
    Activity,
    /// Time to check whether auto-lock is due.
    Tick,
    /// The screen on show has a new frame; the redraw after any message draws it.
    Frame,
    SelectTab(Option<u64>),
    CloseTab(u64),
    Tab(u64, TabMessage),
}

impl App {
    fn initial(root: PathBuf) -> Self {
        let settings = Settings::load(&root);
        let layout = Layout::load(&root);
        let keyring_available = KeyStore::available();
        Self {
            root,
            settings,
            keyring_available,
            registry: None,
            vaults: Vec::new(),
            screen: Screen::Loading,
            pending_codes: HashMap::new(),
            pane: Pane::Empty,
            pane_generation: 0,
            tabs: Vec::new(),
            window: iced::Size::new(1100.0, 720.0),
            scale: 1.0,
            active: None,
            next_tab: 1,
            busy: true,
            notice: None,
            search: String::new(),
            hits: Vec::new(),
            last_activity: std::time::Instant::now(),
            servers: Vec::new(),
            events: Events::default(),
            waiting: Vec::new(),
            full_screen: false,
            monitor: None,
            mode: iced::theme::Mode::Light,
            behind: None,
            inspector: None,
            show_inspector: !layout.inspector_hidden,
            layout,
            laid_out: HashSet::new(),
        }
    }

    pub fn new(root: PathBuf) -> (Self, Task<Message>) {
        let app = Self::initial(root.clone());
        let (keys, events) = (app.keys(), app.events.clone());
        let load = Task::perform(
            blocking(move || open_all(&root, keys, &events)),
            Message::Loaded,
        );
        let scale = iced::window::latest()
            .and_then(iced::window::scale_factor)
            .map(Message::Scale);
        let monitor = iced::window::latest()
            .and_then(iced::window::monitor_size)
            .map(Message::Monitor);
        let mode = iced::system::theme().map(Message::Appearance);
        (app, Task::batch([load, scale, monitor, mode]))
    }

    pub fn theme(&self) -> iced::Theme {
        crate::ui::theme(self.mode)
    }

    pub fn title(&self) -> String {
        match self.active.and_then(|id| self.tab(id)) {
            Some(tab) => format!("{} — Halo", tab.title()),
            None => "Halo".into(),
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let sessions = Subscription::batch(
            self.tabs
                .iter()
                .map(|t| Subscription::run_with(t.watch(), tabs::events)),
        )
        .map(|(tab, message)| Message::Tab(tab, message));
        let window = iced::window::events().filter_map(|(_, event)| match event {
            iced::window::Event::Resized(size) => Some(Message::WindowSize(size)),
            iced::window::Event::Rescaled(scale) => Some(Message::Scale(scale)),
            _ => None,
        });
        // Only the screen on show redraws when its frames arrive.
        let frames = self
            .active
            .and_then(|id| self.tab(id))
            .and_then(Tab::frame_watch)
            .map(|watch| {
                Subscription::run_with(watch, crate::screen::frames).map(|_| Message::Frame)
            });
        let activity = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { .. })
            | iced::Event::Mouse(
                iced::mouse::Event::ButtonPressed(_) | iced::mouse::Event::WheelScrolled { .. },
            ) => Some(Message::Activity),
            _ => None,
        });
        let ticks = (self.settings.auto_lock_minutes > 0 && self.any_unlocked())
            .then(|| Subscription::run(ticks).map(|()| Message::Tick));
        let core_events =
            Subscription::run_with(self.events.clone(), Events::stream).map(Message::Core);
        // Shortcuts only reach here when no widget used the key.
        let shortcuts = iced::event::listen_with(|event, status, _| match (event, status) {
            (
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }),
                iced::event::Status::Ignored,
            ) => crate::shortcuts::shortcut(&key, modifiers)
                .or_else(|| crate::shortcuts::focus_move(&key, modifiers))
                .map(Message::Shortcut),
            _ => None,
        });
        let network = Subscription::run(network).map(Message::Network);
        let appearance = iced::system::theme_changes().map(Message::Appearance);
        Subscription::batch(
            [
                sessions,
                window,
                activity,
                core_events,
                shortcuts,
                network,
                appearance,
            ]
            .into_iter()
            .chain(frames)
            .chain(ticks),
        )
    }

    /// Unlocked vaults as (id, name, core), for the Move pane.
    fn unlocked_vaults(&self) -> Vec<(String, String, Arc<HaloCore>)> {
        self.vaults
            .iter()
            .filter_map(|v| {
                v.unlocked_core()
                    .map(|c| (v.entry.id.clone(), v.entry.name.clone(), c.clone()))
            })
            .collect()
    }

    /// The server account a vault syncs with, if it's a server vault.
    fn server_of(&self, vault: &str) -> Option<&Server> {
        let account = match &self.vault(vault)?.entry.kind {
            VaultKind::Server { account_id, .. } => account_id.clone(),
            _ => return None,
        };
        self.servers.iter().find(|s| s.id() == account)
    }

    /// What the core reported from one of its threads.
    fn core_event(&mut self, event: server::Event) -> Task<Message> {
        use server::Event as E;
        // The open Members or Recovery page reloads what it shows.
        let pane = match &mut self.pane {
            Pane::Members(p) => p.event(&event).map(Message::Members),
            Pane::Recovery(p) => p.event(&event).map(Message::Recovery),
            _ => Task::none(),
        };
        let pane = pane.map(self.pane_result());
        let mut task = Task::none();
        match event {
            E::Status(account) => {
                let Some(s) = self.servers.iter_mut().find(|s| s.id() == account) else {
                    return pane;
                };
                let was_unlocked = s.info.key_pair_unlocked;
                s.refresh();
                // Keys adopted after an approved recovery are handed out once,
                // in the first status read after the key pair unlocked.
                if !was_unlocked
                    && s.info.key_pair_unlocked
                    && s.info.recovery_request == Some(RecoveryRequestState::Approved)
                {
                    task = self.adopt_recovery(&account);
                }
            }
            E::VaultChanged(id) => {
                self.adopt_pulled_name(&id);
                self.refresh_keeping_pane(&id);
            }
            E::MembersChanged(id) => self.refresh_keeping_pane(&id),
            E::Notice { vault, message } => {
                let name = vault.and_then(|id| self.vault(&id).map(|v| v.entry.name.clone()));
                self.notice = Some(match name {
                    Some(name) => format!("{name}: {message}"),
                    None => message,
                });
            }
            E::VaultGone(id) => {
                let name = self
                    .vault(&id)
                    .map(|v| v.entry.name.clone())
                    .unwrap_or_default();
                self.notice = Some(format!(
                    "{name} was deleted on the server, or your access to it was removed. \
                     Save a backup from its page if you need it, then remove it."
                ));
            }
            E::Rotation { vault, done, total } => {
                if let Some(v) = self.vault_mut(&vault) {
                    // (total, total) comes just before the commit.
                    v.rotation = (total == 0 || done < total).then_some((done, total));
                }
            }
            E::GroupGrants { vault, adding } => {
                if let Some(v) = self.vault_mut(&vault) {
                    v.adding = adding;
                }
            }
            E::PendingRecovers(vault) => task = self.count_pending_recovers(vault),
            E::RecoveryKeyChanged { vault, fingerprint } => {
                if let Some(v) = self.vault_mut(&vault) {
                    v.recovery_key = Some(fingerprint);
                    self.notice = Some(format!(
                        "{}: the server's recovery key changed. Compare its fingerprint with a \
                         Recovery admin in Members before you trust it; until then the vault \
                         stays on its old key.",
                        v.entry.name
                    ));
                }
            }
            E::RecoveryTurnedOn(vault) => {
                if let Some(v) = self.vault(&vault) {
                    self.notice = Some(format!(
                        "{} is now recoverable by admins: if a member loses their passphrase and \
                         Recovery Key, a Recovery admin can give them this vault back. You can \
                         turn it off in Members.",
                        v.entry.name
                    ));
                }
            }
            E::RecoveryRequest { account, state } => {
                let message = match state {
                    RecoveryRequestState::Open => None,
                    RecoveryRequestState::Approved => {
                        task = self.adopt_recovery(&account);
                        Some("Your recovery request was approved.")
                    }
                    RecoveryRequestState::Denied => Some("Your recovery request was refused."),
                    RecoveryRequestState::Cancelled => Some("Your recovery request was withdrawn."),
                    RecoveryRequestState::Expired => Some("Your recovery request expired."),
                };
                if let Some(m) = message {
                    self.notice = Some(m.into());
                }
            }
            E::RecoveryRequests { .. } | E::RecoveryHolders { .. } | E::RecoveryProgress { .. } => {
            }
        }
        Task::batch([pane, task])
    }

    /// Adopts an approved recovery's keys in the background.
    fn adopt_recovery(&self, account: &str) -> Task<Message> {
        let (Some(registry), Some(server)) = (
            self.registry.clone(),
            self.servers.iter().find(|s| s.id() == account),
        ) else {
            return Task::none();
        };
        let id = account.to_owned();
        let (server, keys) = (server.account.clone(), self.keys());
        Task::perform(
            blocking(move || recovery::adopt_approved(&registry, &server, keys)),
            move |result| Message::RecoveryAdopted(id.clone(), result),
        )
    }

    /// Asks how many members wait to be re-added, for a Manager's notice.
    fn count_pending_recovers(&self, vault: String) -> Task<Message> {
        let Some(server) = self.server_of(&vault) else {
            return Task::none();
        };
        let account = server.account.clone();
        Task::perform(
            blocking(move || {
                let members = account.vault_members(vault.clone()).ok()?;
                let count = members.pending_recovers().ok()?.len();
                Some((vault, count))
            }),
            |found| match found {
                Some((vault, count)) => Message::PendingRecovers(vault, count),
                None => Message::Ignore,
            },
        )
    }

    /// How a server vault's sync is going, for its sidebar header.
    fn sync_label(&self, vault: &Vault) -> String {
        if let Some((done, total)) = vault.rotation {
            return match total {
                0 => "updating keys".into(),
                _ => format!(
                    "updating keys {}%",
                    u64::from(done) * 100 / u64::from(total)
                ),
            };
        }
        if vault.adding > 0 {
            return format!("adding {} from groups", vault.adding);
        }
        self.server_of(&vault.entry.id)
            .and_then(|s| {
                s.account
                    .vault_status(vault.entry.id.clone())
                    .or(Some(s.status.clone()))
            })
            .map(|status| server::status_label(&status))
            .unwrap_or_default()
    }

    fn any_unlocked(&self) -> bool {
        self.vaults.iter().any(|v| v.state == VaultState::Unlocked)
            || self.servers.iter().any(|s| s.info.key_pair_unlocked)
            || matches!(&self.pane, Pane::Recovery(p) if p.showing_recovery_key())
    }

    fn keep_vault_code(&mut self, vault: String, key: vault::RecoveryKey) {
        let owner = match key.backup {
            Some(path) => KeyOwner::Backup { vault, path },
            None => KeyOwner::Vault(vault),
        };
        self.pending_codes.insert(owner, key.code);
    }

    fn code_unlocked(&self, owner: &KeyOwner) -> bool {
        let vault_open = |id: &str| {
            self.vault(id)
                .and_then(|v| v.core.as_ref())
                .is_some_and(|core| core.state() == VaultState::Unlocked)
        };
        match owner {
            KeyOwner::Vault(id) => vault_open(id),
            KeyOwner::Account(id) => self
                .servers
                .iter()
                .find(|s| s.id() == id)
                .is_some_and(|s| s.account.info().key_pair_unlocked),
            KeyOwner::Backup { vault, .. } => {
                vault_open(vault)
                    && self
                        .server_of(vault)
                        .is_some_and(|s| s.account.info().key_pair_unlocked)
            }
        }
    }

    // A worker may finish after its pane closed and the owner unlocked again.
    fn available_code(&self) -> Option<&KeyOwner> {
        self.pending_codes
            .keys()
            .find(|owner| self.code_unlocked(owner))
    }

    fn visible_code(&self) -> Option<&str> {
        let Screen::RecoveryKey(owner) = &self.screen else {
            return None;
        };
        self.pending_codes
            .get(owner)
            .filter(|_| self.code_unlocked(owner))
            .map(|code| code.as_str())
    }

    fn resume_code(&mut self, owner: KeyOwner) {
        let next = if self.pending_codes.contains_key(&owner) && self.code_unlocked(&owner) {
            Some(owner)
        } else if let KeyOwner::Account(id) = &owner {
            // Unlocking the account also opens its server vaults. Each exported
            // backup has a separate code, even for two files from the same vault.
            self.pending_codes
                .keys()
                .find(|key| {
                    matches!(key, KeyOwner::Backup { vault, .. }
                    if self.server_of(vault).is_some_and(|s| s.id() == id))
                        && self.code_unlocked(key)
                })
                .cloned()
        } else {
            None
        };
        if let Some(next) = next {
            self.show(Pane::Empty);
            self.screen = Screen::RecoveryKey(next);
        }
    }

    fn refresh_servers(&mut self) {
        for s in &mut self.servers {
            s.refresh();
        }
    }

    /// Brings the vault list in line with the registry: vaults added (a server
    /// vault made or attached) or gone, and states changed.
    fn reload_vaults(&mut self) {
        let Some(registry) = self.registry.clone() else {
            return;
        };
        let entries = registry.vaults();
        self.vaults
            .retain(|v| entries.iter().any(|e| e.id == v.entry.id));
        for entry in entries {
            match self.vaults.iter_mut().find(|v| v.entry.id == entry.id) {
                Some(v) => {
                    v.entry = entry;
                    let _ = v.reload();
                }
                None => {
                    let id = entry.id.clone();
                    let vault = match registry.core(id.clone()) {
                        Ok(core) => {
                            core.set_listener(Some(self.events.core_listener(id)));
                            Vault::new(entry, Some(core), None)
                        }
                        Err(e) => Vault::new(entry, None, Some(e.to_string())),
                    };
                    self.vaults.push(vault);
                }
            }
        }
        if !self.vaults.is_empty() && matches!(self.screen, Screen::Create(_)) {
            self.screen = Screen::Main;
        }
        self.run_search();
    }

    /// A server vault's name arrives with its first pull: show it.
    fn adopt_pulled_name(&mut self, vault_id: &str) {
        let Some(registry) = self.registry.clone() else {
            return;
        };
        let Some(v) = self.vault_mut(vault_id) else {
            return;
        };
        let pulled = v
            .unlocked_core()
            .and_then(|c| c.vault_name().ok().flatten());
        if let Some(name) = pulled.filter(|n| *n != v.entry.name) {
            if registry
                .set_cached_name(vault_id.to_owned(), name.clone())
                .is_ok()
            {
                v.entry.name = name;
            }
        }
    }

    fn run_search(&mut self) {
        self.hits.clear();
        let text = self.search.trim();
        if text.is_empty() {
            return;
        }
        for v in &self.vaults {
            if let Some(core) = v.unlocked_core() {
                for hit in core.search(text.to_owned()).unwrap_or_default() {
                    self.hits.push((v.entry.id.clone(), hit));
                }
            }
        }
    }

    /// What a new graphical session asks for: the area beside the sidebar
    /// and under the tab bar, and the keyboard layout.
    fn graphical_open(
        &self,
        protocol: ProtocolTag,
        settings: &DisplaySettings,
    ) -> halo_ffi::GraphicalOpen {
        // The area under the tab bar and toolbar, beside the sidebar unless full screen.
        let side = if self.full_screen { 0.0 } else { 301.0 };
        let view = iced::Size::new(
            (self.window.width - side).max(200.0),
            (self.window.height - 75.0).max(200.0),
        );
        let (width, height, scale_percent) =
            settings.first(protocol, view, self.monitor, self.scale);
        let layout = settings.keyboard_layout.trim();
        halo_ffi::GraphicalOpen {
            width,
            height,
            scale_percent,
            keyboard_layout: if layout.is_empty() || layout == "auto" {
                keyboard_layout()
            } else {
                layout.to_owned()
            },
            phone: false,
        }
    }

    /// Saves the open tabs (connected and waiting) for the next launch.
    fn save_tabs(&self) {
        let tabs = self
            .tabs
            .iter()
            .map(Tab::saved)
            .chain(self.waiting.iter().map(|w| w.1.clone()))
            .collect();
        let _ = restore::save(&self.root, tabs);
    }

    fn set_full_screen(&mut self, on: bool) -> Task<Message> {
        self.full_screen = on;
        let mode = if on {
            iced::window::Mode::Fullscreen
        } else {
            iced::window::Mode::Windowed
        };
        iced::window::latest().and_then(move |id| iced::window::set_mode(id, mode))
    }

    fn shortcut(&mut self, shortcut: Shortcut) -> Task<Message> {
        // The Library, then each tab, in order.
        let order: Vec<Option<u64>> = std::iter::once(None)
            .chain(self.tabs.iter().map(|t| Some(t.id)))
            .collect();
        let at = order.iter().position(|t| *t == self.active).unwrap_or(0);
        match shortcut {
            Shortcut::NextTab => self.active = order[(at + 1) % order.len()],
            Shortcut::PreviousTab => self.active = order[(at + order.len() - 1) % order.len()],
            Shortcut::CloseTab => {
                if let Some(id) = self.active {
                    return self.update(Message::CloseTab(id));
                }
            }
            Shortcut::ToggleInspector => return self.update(Message::ToggleInspector),
            Shortcut::FocusNext => return iced::widget::operation::focus_next(),
            Shortcut::FocusPrevious => return iced::widget::operation::focus_previous(),
            Shortcut::FullScreen => {
                if self.full_screen || self.active.is_some() {
                    return self.set_full_screen(!self.full_screen);
                }
            }
        }
        Task::none()
    }

    /// Where vault keys go: the keyring only while "Remember vault keys" is on.
    fn keys(&self) -> KeyStore {
        if self.keyring_available && self.settings.remember_keys {
            KeyStore::System
        } else {
            KeyStore::Off
        }
    }

    fn vault_mut(&mut self, id: &str) -> Option<&mut Vault> {
        self.vaults.iter_mut().find(|v| v.entry.id == id)
    }

    fn vault(&self, id: &str) -> Option<&Vault> {
        self.vaults.iter().find(|v| v.entry.id == id)
    }

    fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Shows the Library with this pane. A sheet keeps the detail it covers;
    /// closing it (showing `Empty`) brings that detail back.
    fn show(&mut self, pane: Pane) {
        self.pane_generation += 1;
        let old = std::mem::replace(&mut self.pane, pane);
        if self.pane.is_sheet() {
            if !old.is_sheet() {
                self.behind = Some(old);
            }
        } else {
            let restore = matches!(self.pane, Pane::Empty) && old.is_sheet();
            match self.behind.take() {
                Some(Pane::Node {
                    ref vault, ref row, ..
                }) if restore => {
                    let (vault, id) = (vault.clone(), row.id.clone());
                    self.select_node(vault, id);
                }
                Some(behind) if restore => self.pane = behind,
                _ => {}
            }
            self.sync_inspector();
        }
        self.active = None;
    }

    /// The computer or folder selected in the sidebar, even under a sheet.
    fn selected(&self) -> Option<(&str, &NodeRow)> {
        let pane = if self.pane.is_sheet() {
            self.behind.as_ref()?
        } else {
            &self.pane
        };
        match pane {
            Pane::Node { vault, row, .. } => Some((vault, row)),
            _ => None,
        }
    }

    /// Opens, keeps or closes the inspector so it follows the selection.
    fn sync_inspector(&mut self) {
        let want = self
            .show_inspector
            .then(|| self.selected().map(|(v, r)| (v.to_owned(), r.id.clone())))
            .flatten();
        let Some((vault, id)) = want else {
            self.inspector = None;
            return;
        };
        if self
            .inspector
            .as_ref()
            .is_some_and(|i| i.vault == vault && i.node == id)
        {
            return;
        }
        self.inspector = self
            .vault(&vault)
            .and_then(Vault::unlocked_core)
            .cloned()
            .map(|core| Inspector::open(vault, id, core));
    }

    fn select_node(&mut self, vault: String, id: String) {
        let row = self
            .vault(&vault)
            .and_then(|v| v.unlocked_core().and_then(|c| c.node(id.clone()).ok()))
            .filter(|r| !r.deleted);
        let core = self.vault(&vault).and_then(|v| v.unlocked_core().cloned());
        if let (Some(row), Some(core)) = (row, core) {
            let endpoints = endpoint_info(&core, &row);
            self.show(Pane::Node {
                vault,
                row,
                endpoints,
            });
        } else {
            self.show(Pane::Empty);
        }
    }

    /// Reloads one vault's tree and the pane's row, showing any failure.
    fn refresh(&mut self, vault_id: &str) {
        let Some(vault) = self.vault_mut(vault_id) else {
            return;
        };
        let result = vault.reload();
        let core = vault.unlocked_core().cloned();
        if let Err(e) = result {
            self.notice = Some(e);
        }
        self.run_search();
        if self.pane.vault() != Some(vault_id) {
            return;
        }
        match (&mut self.pane, core) {
            (Pane::Node { row, endpoints, .. }, Some(core)) => match core.node(row.id.clone()) {
                Ok(fresh) if !fresh.deleted => {
                    *endpoints = endpoint_info(&core, &fresh);
                    *row = fresh;
                }
                _ => self.pane = Pane::Empty,
            },
            (Pane::Unlock { .. }, Some(_)) | (_, None) => self.pane = Pane::Empty,
            _ => {}
        }
        self.after_refresh(vault_id);
    }

    /// Keeps what a sheet covers and the inspector in step with a reloaded vault.
    fn after_refresh(&mut self, vault_id: &str) {
        let core = self
            .vault(vault_id)
            .and_then(|v| v.unlocked_core().cloned());
        if let Some(Pane::Node {
            vault,
            row,
            endpoints,
        }) = &mut self.behind
        {
            if vault == vault_id {
                match core.as_ref().and_then(|c| c.node(row.id.clone()).ok()) {
                    Some(fresh) if !fresh.deleted => {
                        if let Some(core) = &core {
                            *endpoints = endpoint_info(core, &fresh);
                        }
                        *row = fresh;
                    }
                    _ => self.behind = None,
                }
            }
        }
        if core.is_none() && self.behind.as_ref().and_then(Pane::vault) == Some(vault_id) {
            self.behind = None;
        }
        if core.is_none() && self.inspector.as_ref().is_some_and(|i| i.vault == vault_id) {
            self.inspector = None;
        }
        if !self.pane.is_sheet() {
            self.sync_inspector();
        }
    }

    /// Reloads a vault's tree and search hits, leaving the pane alone unless the
    /// vault locked.
    fn refresh_keeping_pane(&mut self, vault_id: &str) {
        if let Some(vault) = self.vault_mut(vault_id) {
            if let Err(e) = vault.reload() {
                self.notice = Some(e);
            }
        }
        self.run_search();
        let locked = self
            .vault(vault_id)
            .is_none_or(|v| v.state != VaultState::Unlocked);
        if locked && self.pane.vault() == Some(vault_id) && !matches!(self.pane, Pane::Vault(_)) {
            self.pane_generation += 1;
            self.pane = Pane::Empty;
        }
        self.after_refresh(vault_id);
    }

    /// Where a new item goes: inside the selected folder, beside the selected computer,
    /// else at the top level.
    fn insertion_parent(&self, vault_id: &str) -> Option<String> {
        match &self.pane {
            Pane::Node { vault, row, .. } if vault == vault_id => match row.kind {
                NodeKindTag::Folder => Some(row.id.clone()),
                NodeKindTag::Host => row.parent_id.clone(),
            },
            _ => None,
        }
    }

    /// Gives newly loaded vaults their saved sections, then saves the
    /// layout when it changed, so it comes back on the next launch.
    fn remember_layout(&mut self) {
        let mut layout = self.layout.clone();
        for vault in &mut self.vaults {
            let id = vault.entry.id.clone();
            if self.laid_out.insert(id.clone()) {
                vault.collapsed = layout.collapsed.contains(&id);
                if let Some(open) = layout.expanded_folders.get(&id) {
                    vault.expanded = open.iter().cloned().collect();
                    if let Err(e) = vault.reload() {
                        vault.error = Some(e);
                    }
                }
            }
            layout.set_vault(&id, vault.collapsed, &vault.expanded);
        }
        layout.inspector_hidden = !self.show_inspector;
        if layout != self.layout {
            // The layout is a convenience: a failed write just isn't remembered.
            let _ = layout.save(&self.root);
            self.layout = layout;
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let was_unlocking = matches!(self.pane, Pane::Unlock { .. });
        let task = self.handle(message);
        self.remember_layout();
        // Like a Mac sheet, the unlock form starts with its field focused.
        if !was_unlocking && matches!(self.pane, Pane::Unlock { .. }) {
            return Task::batch([task, iced::widget::operation::focus(UNLOCK_FIELD)]);
        }
        task
    }

    // A fresh instance matters even when the same vault is reopened.
    fn pane_result(&self) -> impl Fn(Message) -> Message + use<> {
        let generation = self.pane_generation;
        let owner = match &self.pane {
            Pane::Server(p) => p.account.clone(),
            Pane::Recovery(p) => Some(p.account.clone()),
            pane => pane.vault().map(str::to_owned),
        };
        move |msg| Message::PaneResult(generation, owner.clone(), Box::new(msg))
    }

    fn signed_out(&mut self, account: &str, revoked: bool) {
        self.refresh_servers();
        self.reload_vaults();
        let host = self
            .servers
            .iter()
            .find(|s| s.id() == account)
            .map_or_else(String::new, |s| format!(" of {}", s.info.host));
        let warning = if revoked {
            ""
        } else {
            " The server couldn't be told. Remove this device in its web admin."
        };
        self.notice = Some(format!("Signed out{host}. Its vaults are locked.{warning}"));
    }

    /// An obsolete sheet cannot receive results, but a completed write still
    /// belongs to the library. Never navigate or display a secret here.
    fn reconcile_closed_pane(&mut self, owner: Option<String>, message: Message) {
        match message {
            Message::Server(ServerMessage::SignedOut { account, revoked }) => {
                self.signed_out(&account, revoked);
            }
            Message::Server(ServerMessage::SignedIn(Ok(server::SignInStep::SignedIn(
                account,
                _,
            )))) => {
                let server = Server::listen(account, &self.events);
                self.servers.retain(|s| s.id() != server.id());
                self.servers.push(server);
                self.reload_vaults();
            }
            Message::Server(
                ServerMessage::KeyPairSetUp(Ok((code, _)))
                | ServerMessage::RecoveryKeyMade(Ok(code)),
            ) => {
                if let Some(id) = owner {
                    self.pending_codes
                        .insert(KeyOwner::Account(id), Zeroizing::new(code));
                }
                self.refresh_servers();
                self.reload_vaults();
            }
            Message::Recovery(RecoveryMessage::Asked(recovery::Asked::Code(code))) => {
                if let Some(id) = owner {
                    self.pending_codes
                        .insert(KeyOwner::Account(id), Zeroizing::new(code.into_string()));
                }
            }
            Message::Server(
                ServerMessage::VaultAdded(Ok(_)) | ServerMessage::KeyPairDone(Ok(_)),
            )
            | Message::Recovery(RecoveryMessage::RequestRead(Ok(_))) => {
                self.refresh_servers();
                self.reload_vaults();
            }
            Message::Members(MembersMessage::Changed(change, Ok(()))) => {
                if let Some(id) = owner {
                    if matches!(change, members::Change::TrustKey) {
                        if let Some(v) = self.vault_mut(&id) {
                            v.recovery_key = None;
                        }
                    }
                    self.refresh_keeping_pane(&id);
                }
            }
            Message::VaultPane(VaultMessage::Finished(Ok(result))) => {
                if let Some(id) = owner {
                    if let vault::Finish::RecoveryKey(code) = result {
                        self.keep_vault_code(id.clone(), code);
                    }
                    self.refresh_keeping_pane(&id);
                }
            }
            _ => {}
        }
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PaneResult(generation, owner, message) => {
                if generation == self.pane_generation {
                    return self.handle(*message);
                }
                self.reconcile_closed_pane(owner, *message);
            }
            Message::Appearance(mode) => {
                if mode != iced::theme::Mode::None {
                    self.mode = mode;
                }
            }
            Message::Loaded(Ok(loaded)) => {
                let Loaded {
                    registry,
                    opened,
                    servers,
                    notices,
                } = loaded;
                self.busy = false;
                self.registry = Some(registry);
                self.servers = servers;
                if let Some(n) = notices.into_iter().next() {
                    self.notice = Some(n);
                }
                for o in opened {
                    if let Some(n) = o.notice {
                        self.notice = Some(format!("{}: {n}", o.entry.name));
                    }
                    let vault = match o.core {
                        Ok(core) => {
                            core.set_listener(Some(self.events.core_listener(o.entry.id.clone())));
                            Vault::new(o.entry, Some(core), None)
                        }
                        Err(e) => Vault::new(o.entry, None, Some(e)),
                    };
                    self.vaults.push(vault);
                }
                self.screen = if self.vaults.is_empty() && self.servers.is_empty() {
                    Screen::Create(CreateForm::new("Halo", false))
                } else {
                    Screen::Main
                };
                // Last launch's tabs come back, not connected.
                for saved in restore::load(&self.root) {
                    if self.vault(&saved.vault).is_some() {
                        self.waiting.push((self.next_tab, saved));
                        self.next_tab += 1;
                    }
                }
                if let Some(first_locked) =
                    self.vaults.iter().find(|v| v.state == VaultState::Locked)
                {
                    let vault = first_locked.entry.id.clone();
                    self.show(Pane::Unlock {
                        vault,
                        secret: String::new(),
                        recovery: false,
                    });
                }
            }
            Message::Loaded(Err(e)) => {
                self.busy = false;
                self.screen = Screen::Fatal(e);
            }
            Message::DismissNotice => self.notice = None,

            Message::NewVault => self.screen = Screen::Create(CreateForm::new("", true)),
            Message::CreateName(s) => {
                if let Screen::Create(f) = &mut self.screen {
                    f.name = s;
                }
            }
            Message::CreatePassphrase(s) => {
                if let Screen::Create(f) = &mut self.screen {
                    f.passphrase = s;
                }
            }
            Message::CreateConfirm(s) => {
                if let Screen::Create(f) = &mut self.screen {
                    f.confirm = s;
                }
            }
            Message::CreateCancel => {
                if matches!(&self.screen, Screen::Create(f) if f.cancellable) {
                    self.screen = Screen::Main;
                }
            }
            Message::CreateSubmit => {
                let (Screen::Create(form), Some(registry)) = (&self.screen, &self.registry) else {
                    return Task::none();
                };
                if self.busy {
                    return Task::none();
                }
                if form.passphrase != form.confirm {
                    self.notice = Some("The passphrases don't match.".into());
                    return Task::none();
                }
                self.busy = true;
                self.notice = None;
                let (registry, keys) = (registry.clone(), self.keys());
                let (name, passphrase) = (form.name.clone(), form.passphrase.clone());
                return Task::perform(
                    blocking(move || create_vault(&registry, keys, name, passphrase)),
                    Message::Created,
                );
            }
            Message::Created(result) => {
                self.busy = false;
                match result {
                    Ok(created) => {
                        if let Some(e) = &created.key_error {
                            self.notice = Some(key_not_saved(e));
                        }
                        let id = created.entry.id.clone();
                        created
                            .core
                            .set_listener(Some(self.events.core_listener(id.clone())));
                        self.vaults
                            .push(Vault::new(created.entry, Some(created.core), None));
                        let owner = KeyOwner::Vault(id);
                        self.pending_codes
                            .insert(owner.clone(), Zeroizing::new(created.code));
                        self.resume_code(owner);
                    }
                    Err(e) => self.notice = Some(e),
                }
            }
            Message::CopyRecoveryKey => {
                if let Some(code) = self.visible_code() {
                    return iced::clipboard::write(code.to_owned());
                }
            }
            Message::RecoveryKeySaved => {
                if let (Screen::RecoveryKey(owner), Some(_)) = (&self.screen, self.visible_code()) {
                    let account = match owner {
                        KeyOwner::Account(id) => Some(id.clone()),
                        KeyOwner::Backup { vault, .. } => {
                            self.server_of(vault).map(|s| s.id().to_owned())
                        }
                        KeyOwner::Vault(_) => None,
                    };
                    self.pending_codes.remove(owner);
                    self.screen = Screen::Main;
                    if let Some(id) = account {
                        self.resume_code(KeyOwner::Account(id));
                    }
                }
            }

            Message::VaultClicked(id) => {
                let Some(vault) = self.vault_mut(&id) else {
                    return Task::none();
                };
                match vault.state {
                    VaultState::Unlocked => vault.collapsed = !vault.collapsed,
                    VaultState::Locked => {
                        self.show(Pane::Unlock {
                            vault: id,
                            secret: String::new(),
                            recovery: false,
                        });
                    }
                    _ => {}
                }
            }
            Message::ToggleFolder { vault, id } => {
                if let Some(v) = self.vault_mut(&vault) {
                    if !v.expanded.remove(&id) {
                        v.expanded.insert(id);
                    }
                }
                self.refresh(&vault);
            }
            Message::SelectNode { vault, id } => {
                // Search and Favorites include children of collapsed folders,
                // which aren't in the visible row cache.
                self.behind = None;
                self.select_node(vault, id);
            }
            Message::EditNode { vault, id } => {
                self.show_inspector = true;
                if self
                    .selected()
                    .is_none_or(|(v, r)| v != vault || r.id != id)
                {
                    self.select_node(vault, id);
                } else {
                    self.sync_inspector();
                }
            }
            Message::TopMenu(entry) => match entry.command {
                MenuCommand::Session(action) => {
                    if let Some(id) = self.active {
                        return self.update(Message::Tab(id, TabMessage::Toolbar(action)));
                    }
                }
                MenuCommand::Credentials => {
                    if let Some(v) = self.current_vault().map(str::to_owned) {
                        return self.update(Message::OpenCredentials(v));
                    }
                }
                MenuCommand::Settings => return self.update(Message::OpenSettings),
                MenuCommand::UnsavedKey => {
                    if let Some(owner) = self.available_code().cloned() {
                        self.resume_code(owner);
                    }
                }
                MenuCommand::Lock => return self.update(Message::LockAll),
                MenuCommand::Inspector => return self.update(Message::ToggleInspector),
            },
            Message::ToggleInspector => {
                self.show_inspector = !self.show_inspector;
                self.sync_inspector();
            }
            Message::MoveNode { vault, id } => {
                if let Some(registry) = self.registry.clone() {
                    let vaults = self.unlocked_vaults();
                    if let Some(pane) = MovePane::open(registry, vault, vec![id], vaults) {
                        self.show(Pane::Move(pane));
                    }
                }
            }
            Message::Favorite { vault, id, on } => {
                if let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) {
                    match core.set_favorite(vec![id], on) {
                        Ok(()) => self.refresh(&vault),
                        Err(e) => self.notice = Some(e.to_string()),
                    }
                }
            }
            Message::OpenCredentials(vault) => {
                if let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) {
                    self.show(Pane::Credentials(CredentialsPane::open(vault, core)));
                }
            }
            Message::OpenTrash(vault) => {
                if let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) {
                    self.show(Pane::Trash(TrashPane::open(vault, core)));
                }
            }
            Message::OpenVault(id) => {
                let (Some(registry), Some(v)) = (self.registry.clone(), self.vault(&id)) else {
                    return Task::none();
                };
                if let Some(core) = v.core.clone() {
                    let pane = VaultPane::open(
                        id,
                        v.entry.name.clone(),
                        v.entry.kind.clone(),
                        registry,
                        core,
                    );
                    self.show(Pane::Vault(pane));
                }
            }
            Message::ToggleVault(id) => {
                if let Some(v) = self.vault_mut(&id) {
                    v.collapsed = !v.collapsed;
                }
            }
            Message::Search(text) => {
                self.search = text;
                self.run_search();
            }
            Message::Inspector(message) => {
                let Some(pane) = &mut self.inspector else {
                    return Task::none();
                };
                let vault = pane.vault.clone();
                match pane.update(message) {
                    inspector::Outcome::Stay => {}
                    inspector::Outcome::Changed => self.refresh(&vault),
                    inspector::Outcome::ChooseGuest { host, endpoint } => {
                        return self.update(Message::ChooseGuest {
                            vault,
                            host,
                            endpoint,
                        });
                    }
                }
            }
            Message::Credentials(message) => {
                let Pane::Credentials(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                let vault = pane.vault.clone();
                match outcome {
                    credentials::Outcome::Stay => {}
                    credentials::Outcome::Changed => self.refresh_keeping_pane(&vault),
                    credentials::Outcome::Close => self.show(Pane::Empty),
                }
                return task.map(Message::Credentials);
            }
            Message::TrashPane(message) => {
                let Pane::Trash(pane) = &mut self.pane else {
                    return Task::none();
                };
                let vault = pane.vault.clone();
                match pane.update(message) {
                    library::Outcome::Changed => self.refresh_keeping_pane(&vault),
                    library::Outcome::Close => self.show(Pane::Empty),
                    library::Outcome::Stay | library::Outcome::Moved { .. } => {}
                }
            }
            Message::Move(message) => {
                let Pane::Move(pane) = &mut self.pane else {
                    return Task::none();
                };
                let from = pane.vault.clone();
                match pane.update(message) {
                    library::Outcome::Moved { vault, selected } => {
                        self.refresh(&from);
                        self.refresh(&vault);
                        self.show(Pane::Empty);
                        if let Some(id) = selected {
                            // Show where it went: open its folders, select it.
                            if let Some(core) =
                                self.vault(&vault).and_then(|v| v.unlocked_core().cloned())
                            {
                                let mut parent =
                                    core.node(id.clone()).ok().and_then(|r| r.parent_id);
                                while let Some(p) = parent {
                                    parent = core.node(p.clone()).ok().and_then(|r| r.parent_id);
                                    if let Some(v) = self.vault_mut(&vault) {
                                        v.expanded.insert(p);
                                    }
                                }
                                self.refresh(&vault);
                            }
                            return self.update(Message::SelectNode { vault, id });
                        }
                    }
                    library::Outcome::Close => self.show(Pane::Empty),
                    library::Outcome::Changed | library::Outcome::Stay => {}
                }
            }
            Message::VaultPane(message) => {
                let Pane::Vault(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                let vault = pane.vault.clone();
                match outcome {
                    vault::Outcome::Stay => {}
                    vault::Outcome::Changed => {
                        // The registry has the new name.
                        let entry = self
                            .registry
                            .as_ref()
                            .and_then(|r| r.vaults().into_iter().find(|e| e.id == vault));
                        if let (Some(entry), Some(v)) = (entry, self.vault_mut(&vault)) {
                            v.entry = entry;
                        }
                        self.refresh_keeping_pane(&vault);
                    }
                    vault::Outcome::Locked => {
                        self.refresh_keeping_pane(&vault);
                        self.notice =
                            Some("Restored. Unlock the vault with the backup's passphrase.".into());
                        self.show(Pane::Unlock {
                            vault,
                            secret: String::new(),
                            recovery: false,
                        });
                    }
                    vault::Outcome::Removed => {
                        self.vaults.retain(|v| v.entry.id != vault);
                        self.pending_codes.retain(|owner, _| !matches!(owner,
                            KeyOwner::Vault(id) | KeyOwner::Backup { vault: id, .. } if id == &vault));
                        self.show(Pane::Empty);
                        if self.vaults.is_empty() && self.servers.is_empty() {
                            self.screen = Screen::Create(CreateForm::new("Halo", false));
                        }
                    }
                    vault::Outcome::Close => self.show(Pane::Empty),
                }
                return task.map(Message::VaultPane).map(self.pane_result());
            }
            Message::AutoLock(minutes) => {
                let before = self.settings;
                self.settings.auto_lock_minutes = minutes;
                if let Err(e) = self.settings.save(&self.root) {
                    self.settings = before;
                    self.notice = Some(format!("Couldn't save the setting: {e}"));
                }
                self.last_activity = std::time::Instant::now();
            }
            Message::Activity => self.last_activity = std::time::Instant::now(),
            Message::Tick => {
                let minutes = self.settings.auto_lock_minutes;
                let idle = self.last_activity.elapsed().as_secs();
                if minutes > 0 && self.any_unlocked() && idle >= u64::from(minutes) * 60 {
                    self.notice = Some(format!(
                        "Locked after {minutes} minute{} without use.",
                        if minutes == 1 { "" } else { "s" }
                    ));
                    return self.update(Message::LockAll);
                }
            }
            Message::ChooseGuest {
                vault,
                host,
                endpoint,
            } => {
                let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) else {
                    return Task::none();
                };
                let host_name = core.node(host.clone()).map(|r| r.name).unwrap_or_default();
                let (picker, task) = GuestPicker::open(vault, host, host_name, endpoint, core);
                self.show(Pane::Guests(picker));
                return task.map(Message::Guests);
            }
            Message::Guests(message) => {
                let Pane::Guests(picker) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = picker.update(message);
                match outcome {
                    Outcome::Stay => return task.map(Message::Guests),
                    Outcome::Picked | Outcome::Cancelled => {
                        let (vault, id) = (picker.vault.clone(), picker.host.clone());
                        self.refresh(&vault);
                        return self.update(Message::SelectNode { vault, id });
                    }
                }
            }
            Message::NewFolder(vault) => {
                let parent = self.insertion_parent(&vault);
                self.show(Pane::NewFolder {
                    vault,
                    parent,
                    name: String::new(),
                });
            }
            Message::NewHost(vault) => {
                let parent = self.insertion_parent(&vault);
                self.show(Pane::NewHost {
                    vault,
                    parent,
                    name: String::new(),
                    address: String::new(),
                    protocols: vec![ProtocolTag::Ssh],
                    port: String::new(),
                });
            }
            Message::LockAll => {
                let account_code = match &mut self.pane {
                    Pane::Server(pane) => pane.take_recovery_key(),
                    Pane::Recovery(pane) => pane
                        .take_recovery_key()
                        .map(|code| (pane.account.clone(), code)),
                    Pane::Vault(pane) => {
                        if let Some(key) = pane.take_recovery_key() {
                            let id = pane.vault.clone();
                            self.keep_vault_code(id, key);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some((id, code)) = account_code {
                    self.pending_codes
                        .insert(KeyOwner::Account(id), Zeroizing::new(code));
                }
                if matches!(self.screen, Screen::RecoveryKey(_)) {
                    self.screen = Screen::Main;
                }
                if !self.pending_codes.is_empty() {
                    self.notice = Some(
                        "Halo is locked. Unlock the vault or open its server in Settings to see your unsaved Recovery Key again.".into(),
                    );
                }
                for server in &mut self.servers {
                    server.account.lock_key_pair();
                    server.refresh();
                }
                self.search.clear();
                self.hits.clear();
                self.behind = None;
                // Open sessions keep running on their own connections, as on the Mac.
                for vault in &mut self.vaults {
                    if let Some(core) = &vault.core {
                        core.lock();
                    }
                    let _ = vault.reload();
                }
                self.show(Pane::Empty);
            }
            Message::OpenSettings => self.show(Pane::Settings),

            Message::RememberKeys(on) => {
                let before = self.settings;
                self.settings.remember_keys = on;
                if let Err(e) = self.settings.save(&self.root) {
                    self.settings = before;
                    self.notice = Some(format!("Couldn't save the setting: {e}"));
                    return Task::none();
                }
                if !on {
                    // Forget every key already saved, not just future ones.
                    let vaults: Vec<_> = self.vaults.iter().map(|v| v.entry.id.clone()).collect();
                    let accounts: Vec<_> = self.servers.iter().map(|s| s.id().to_owned()).collect();
                    return Task::perform(
                        blocking(move || {
                            crate::keys::forget_keys(vaults, accounts, KeyStore::delete_item)
                        }),
                        Message::KeysForgotten,
                    );
                }
            }
            Message::KeysForgotten(result) => {
                if let Err(e) = result {
                    self.notice = Some(format!(
                        "Halo couldn't remove every saved key from the keyring: {e}"
                    ));
                }
            }

            Message::UnlockSecret(s) => {
                if let Pane::Unlock { secret, .. } = &mut self.pane {
                    *secret = s;
                }
            }
            Message::UnlockUseRecovery(on) => {
                if let Pane::Unlock {
                    secret, recovery, ..
                } = &mut self.pane
                {
                    *recovery = on;
                    secret.zeroize();
                }
            }
            Message::UnlockSubmit => {
                let Pane::Unlock {
                    vault,
                    secret,
                    recovery,
                } = &self.pane
                else {
                    return Task::none();
                };
                let Some(core) = self.vault(vault).and_then(|v| v.core.clone()) else {
                    return Task::none();
                };
                if self.busy || secret.is_empty() {
                    return Task::none();
                }
                // A server vault opens with its account's key pair, which opens
                // every vault of that account.
                if let Some(server) = self.server_of(vault) {
                    if server.signed_out() {
                        let id = server.id().to_owned();
                        return self.update(Message::OpenServer(id));
                    }
                    let (Some(registry), account) = (self.registry.clone(), server.account.clone())
                    else {
                        return Task::none();
                    };
                    self.busy = true;
                    self.notice = None;
                    let (vault, secret, recovery, keys) =
                        (vault.clone(), secret.clone(), *recovery, self.keys());
                    return Task::perform(
                        blocking(move || {
                            server::unlock_key_pair(&registry, &account, keys, secret, recovery)
                        }),
                        move |result| Message::Unlocked {
                            vault: vault.clone(),
                            result,
                        },
                    );
                }
                self.busy = true;
                self.notice = None;
                let (vault, secret, recovery, keys) =
                    (vault.clone(), secret.clone(), *recovery, self.keys());
                let id = vault.clone();
                return Task::perform(
                    blocking(move || unlock(&core, keys, &id, secret, recovery)),
                    move |result| Message::Unlocked {
                        vault: vault.clone(),
                        result,
                    },
                );
            }
            Message::Unlocked { vault, result } => {
                self.busy = false;
                match result {
                    Ok(key_error) => {
                        if let Some(e) = key_error {
                            self.notice = Some(key_not_saved(&e));
                        }
                        self.show(Pane::Empty);
                        // A server vault's unlock opened the account's others too.
                        let ids: Vec<String> =
                            self.vaults.iter().map(|v| v.entry.id.clone()).collect();
                        for id in ids {
                            self.refresh(&id);
                        }
                        self.refresh_servers();
                        let owner = match self.server_of(&vault) {
                            Some(server) => KeyOwner::Account(server.id().to_owned()),
                            None => KeyOwner::Vault(vault),
                        };
                        self.resume_code(owner);
                    }
                    Err(e) => self.notice = Some(e),
                }
            }
            Message::Core(event) => return self.core_event(event),
            Message::OpenMembers(id) => {
                let Some(v) = self.vault(&id) else {
                    return Task::none();
                };
                let (Some(core), Some(server)) = (v.unlocked_core().cloned(), self.server_of(&id))
                else {
                    return Task::none();
                };
                let (pane, task) = MembersPane::open(
                    id,
                    v.entry.name.clone(),
                    server.account.clone(),
                    core,
                    v.recovery_key.clone(),
                );
                self.show(Pane::Members(pane));
                return task.map(Message::Members).map(self.pane_result());
            }
            Message::Members(message) => {
                let Pane::Members(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                let vault = pane.vault.clone();
                match outcome {
                    members::Outcome::Stay => {}
                    members::Outcome::Close => self.show(Pane::Empty),
                    members::Outcome::AccessChanged => self.refresh_keeping_pane(&vault),
                    members::Outcome::RecoveryKeyTrusted => {
                        if let Some(v) = self.vault_mut(&vault) {
                            v.recovery_key = None;
                        }
                    }
                    members::Outcome::Left => {
                        let name = self
                            .vault(&vault)
                            .map(|v| v.entry.name.clone())
                            .unwrap_or_default();
                        self.notice = Some(format!(
                            "You left {name}. Its copy stays on this computer until you remove \
                             it from its page."
                        ));
                        self.show(Pane::Empty);
                        self.refresh_keeping_pane(&vault);
                    }
                }
                return task.map(Message::Members).map(self.pane_result());
            }
            Message::Recovery(message) => {
                let Pane::Recovery(pane) = &mut self.pane else {
                    return Task::none();
                };
                let previous = pane.section();
                let (task, outcome) = pane.update(message);
                if pane.section() != previous {
                    self.pane_generation += 1;
                }
                match outcome {
                    recovery::Outcome::Stay => {}
                    recovery::Outcome::Close => self.show(Pane::Settings),
                    recovery::Outcome::Changed => {
                        self.refresh_servers();
                        self.reload_vaults();
                    }
                }
                return task.map(Message::Recovery).map(self.pane_result());
            }
            Message::Ignore => {}
            Message::PendingRecovers(vault, count) => {
                if count > 0 && !matches!(&self.pane, Pane::Members(p) if p.vault == vault) {
                    if let Some(v) = self.vault(&vault) {
                        let people = if count == 1 { "member" } else { "members" };
                        self.notice = Some(format!(
                            "{}: {count} {people} with reset keys waiting for you. An admin \
                             approved a reset of their keys: re-add or remove them in Members. \
                             Until then this vault's keys can't change.",
                            v.entry.name
                        ));
                    }
                }
            }
            Message::RecoveryAdopted(account, result) => {
                match result {
                    Ok(notice) => {
                        if notice.is_some() {
                            self.notice = notice;
                        }
                    }
                    Err(e) => self.notice = Some(e),
                }
                self.refresh_servers();
                self.reload_vaults();
                if matches!(self.screen, Screen::Main) && !self.pane.is_sheet() {
                    self.resume_code(KeyOwner::Account(account));
                }
            }
            Message::SignInServer => {
                if let Some(registry) = self.registry.clone() {
                    let pane = ServerPane::sign_in(registry, self.events.clone(), self.keys());
                    self.show(Pane::Server(pane));
                }
            }
            Message::OpenServer(id) => {
                let (Some(registry), Some(server)) = (
                    self.registry.clone(),
                    self.servers.iter().find(|s| s.id() == id),
                ) else {
                    return Task::none();
                };
                let (pane, task) =
                    ServerPane::open(registry, self.events.clone(), self.keys(), server);
                self.show(Pane::Server(pane));
                return task.map(Message::Server).map(self.pane_result());
            }
            Message::Server(message) => {
                let Pane::Server(pane) = &mut self.pane else {
                    return Task::none();
                };
                let unlocked = match &message {
                    ServerMessage::KeyPairDone(Ok(_)) => pane.account.clone(),
                    _ => None,
                };
                let (task, outcome) = pane.update(message);
                match outcome {
                    server::Outcome::Stay => {}
                    server::Outcome::SignedIn(server) => {
                        self.servers.retain(|s| s.id() != server.id());
                        self.servers.push(server);
                        self.reload_vaults();
                    }
                    server::Outcome::VaultsChanged => {
                        self.reload_vaults();
                        self.refresh_servers();
                        if let Some(id) = unlocked {
                            self.resume_code(KeyOwner::Account(id));
                        }
                    }
                    server::Outcome::SignedOut { account, revoked } => {
                        self.signed_out(&account, revoked);
                        self.show(Pane::Settings);
                    }
                    server::Outcome::Removed(id) => {
                        self.servers.retain(|s| s.id() != id);
                        self.pending_codes.remove(&KeyOwner::Account(id));
                        self.show(Pane::Settings);
                    }
                    server::Outcome::Close => self.show(Pane::Settings),
                    server::Outcome::OpenRecovery(account, section) => {
                        let (Some(registry), Some(server)) = (
                            self.registry.clone(),
                            self.servers.iter().find(|s| s.id() == account),
                        ) else {
                            return task.map(Message::Server).map(self.pane_result());
                        };
                        let (pane, open) = RecoveryPane::open(
                            registry,
                            server.account.clone(),
                            self.keys(),
                            section,
                        );
                        let previous = task.map(Message::Server).map(self.pane_result());
                        self.show(Pane::Recovery(pane));
                        return Task::batch([
                            previous,
                            open.map(Message::Recovery).map(self.pane_result()),
                        ]);
                    }
                }
                return task.map(Message::Server).map(self.pane_result());
            }

            Message::FormName(s) => match &mut self.pane {
                Pane::NewFolder { name, .. } | Pane::NewHost { name, .. } => *name = s,
                _ => {}
            },
            Message::FormPort(s) => {
                if let Pane::NewHost { port, .. } = &mut self.pane {
                    *port = s;
                }
            }
            Message::FormAddress(s) => {
                if let Pane::NewHost { address, .. } = &mut self.pane {
                    *address = s;
                }
            }
            Message::FormProtocol(p, on) => {
                if let Pane::NewHost { protocols, .. } = &mut self.pane {
                    protocols.retain(|x| *x != p);
                    if on {
                        protocols.push(p);
                        protocols.sort();
                    }
                }
            }
            Message::FormCancel => self.show(Pane::Empty),
            Message::FormSubmit => return self.submit_form(),
            Message::Trash { vault, id } => {
                let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) else {
                    return Task::none();
                };
                match core.trash_nodes(vec![id]) {
                    Ok(()) => {
                        self.behind = None;
                        self.show(Pane::Empty);
                        self.refresh(&vault);
                    }
                    Err(e) => self.notice = Some(e.to_string()),
                }
            }

            Message::WindowSize(size) => {
                self.window = size;
                return iced::window::latest()
                    .and_then(iced::window::mode)
                    .map(Message::WindowMode);
            }
            Message::WindowMode(mode) => {
                self.full_screen = mode == iced::window::Mode::Fullscreen;
            }
            Message::Frame => {}
            Message::Scale(scale) => self.scale = scale,
            Message::Connect {
                vault,
                host,
                endpoint,
                host_name,
                protocol,
            } => {
                let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) else {
                    return Task::none();
                };
                let settings = if protocol == ProtocolTag::Ssh {
                    DisplaySettings::default()
                } else {
                    DisplaySettings::read(&core, &host, &endpoint)
                };
                let open = self.graphical_open(protocol, &settings);
                let id = self.next_tab;
                match Tab::open(
                    id, vault, host, host_name, endpoint, protocol, core, open, settings,
                ) {
                    Ok(tab) => {
                        self.active = Some(tab.id);
                        self.next_tab += 1;
                        self.tabs.push(tab);
                        self.save_tabs();
                    }
                    Err(e) => self.notice = Some(e.to_string()),
                }
            }
            Message::Monitor(size) => self.monitor = size,
            Message::SelectWaiting(id) => {
                let Some(i) = self.waiting.iter().position(|w| w.0 == id) else {
                    return Task::none();
                };
                let saved = self.waiting[i].1.clone();
                let Some(core) = self
                    .vault(&saved.vault)
                    .and_then(|v| v.unlocked_core().cloned())
                else {
                    // Unlock its vault first; the tab connects when clicked again.
                    self.notice = Some("Unlock this tab's vault to connect it.".into());
                    return self.update(Message::VaultClicked(saved.vault));
                };
                let found = core.node(saved.host.clone()).ok().and_then(|row| {
                    let e = row.endpoints.iter().find(|e| e.id == saved.endpoint)?;
                    Some((row.name.clone(), e.protocol))
                });
                self.waiting.remove(i);
                let Some((host_name, protocol)) = found else {
                    self.notice = Some("That connection no longer exists.".into());
                    self.save_tabs();
                    return Task::none();
                };
                return self.update(Message::Connect {
                    vault: saved.vault,
                    host: saved.host,
                    endpoint: saved.endpoint,
                    host_name,
                    protocol,
                });
            }
            Message::CloseWaiting(id) => {
                self.waiting.retain(|w| w.0 != id);
                self.save_tabs();
            }
            Message::Shortcut(shortcut) => return self.shortcut(shortcut),
            Message::Network(up) => {
                for v in &self.vaults {
                    if let Some(core) = v.unlocked_core() {
                        core.network_changed(up);
                    }
                }
            }
            Message::SelectTab(id) => self.active = id,
            Message::CloseTab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs.remove(i).close();
                    if self.active == Some(id) {
                        self.active = self
                            .tabs
                            .get(i.min(self.tabs.len().saturating_sub(1)))
                            .map(|t| t.id);
                    }
                    if self.tabs.is_empty() && self.full_screen {
                        self.save_tabs();
                        return self.set_full_screen(false);
                    }
                }
                self.save_tabs();
            }
            Message::Tab(id, TabMessage::Close) => return self.update(Message::CloseTab(id)),
            Message::Tab(id, TabMessage::EditConnection) => {
                if let Some(tab) = self.tab(id) {
                    let (vault, host) = (tab.vault.clone(), tab.host.clone());
                    let task = self.update(Message::EditNode { vault, id: host });
                    // Edit beside the session, as the Mac does.
                    self.active = Some(id);
                    return task;
                }
            }
            Message::Tab(_, TabMessage::Toolbar(tabs::ToolbarAction::FullScreen)) => {
                return self.set_full_screen(!self.full_screen);
            }
            Message::Tab(id, message) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    return tab
                        .update(message, self.scale)
                        .map(move |m| Message::Tab(id, m));
                }
            }
        }
        Task::none()
    }

    fn submit_form(&mut self) -> Task<Message> {
        let Some(vault_id) = self.pane.vault().map(str::to_owned) else {
            return Task::none();
        };
        let Some(core) = self
            .vault(&vault_id)
            .and_then(|v| v.unlocked_core().cloned())
        else {
            return Task::none();
        };
        let port = match &self.pane {
            Pane::NewHost { port, .. } if !port.trim().is_empty() => {
                match port.trim().parse::<u16>() {
                    Ok(p) if p > 0 => Some(p),
                    _ => {
                        self.notice = Some("Enter a port from 1 to 65535.".into());
                        return Task::none();
                    }
                }
            }
            _ => None,
        };
        let (created, parent) = match &self.pane {
            Pane::NewFolder { parent, name, .. } => (
                core.create_folder(parent.clone(), name.clone(), Position::End),
                parent.clone(),
            ),
            Pane::NewHost {
                parent,
                name,
                address,
                protocols,
                ..
            } => (
                core.create_host(
                    parent.clone(),
                    name.clone(),
                    address.clone(),
                    protocols.clone(),
                    Position::End,
                ),
                parent.clone(),
            ),
            _ => return Task::none(),
        };
        match created {
            Ok(id) => {
                self.notice = None;
                if let Some(port) = port {
                    if let Err(e) = set_port(&core, &id, port) {
                        self.notice = Some(format!(
                            "The computer was added, but its port wasn't set: {e}"
                        ));
                    }
                }
                if let Some(v) = self.vault_mut(&vault_id) {
                    v.collapsed = false;
                    v.expanded.extend(parent);
                }
                self.pane = Pane::Empty;
                self.refresh(&vault_id);
                self.update(Message::SelectNode {
                    vault: vault_id,
                    id,
                })
            }
            Err(e) => {
                self.notice = Some(e.to_string());
                Task::none()
            }
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let body: Element<'_, Message> = match &self.screen {
            Screen::Loading => {
                ui::screen(column![ui::footnote("Opening your vaults…")].align_x(iced::Center))
            }
            Screen::Fatal(e) => ui::screen(
                column![
                    ui::icon(Icon::TriangleAlert, 48.0).style(|t: &iced::Theme| text::Style {
                        color: Some(t.palette().warning),
                    }),
                    ui::large_title("Halo can't open its data"),
                    ui::body(e.as_str()).align_x(iced::Center),
                    ui::caption(format!("Data folder: {}", self.root.display())),
                ]
                .align_x(iced::Center),
            ),
            Screen::Create(form) => self.create_view(form),
            Screen::RecoveryKey(owner) => self
                .visible_code()
                .map_or_else(|| self.main_window(), |code| recovery_view(owner, code)),
            Screen::Main if self.full_screen && self.active.is_some() => {
                column![self.toolbar(), ui::hr(), self.detail()].into()
            }
            Screen::Main => self.main_window(),
        };
        match &self.notice {
            None => body,
            Some(n) => column![
                body,
                ui::hr(),
                container(
                    row![
                        ui::icon(Icon::CircleAlert, ui::CALLOUT).style(ui::secondary_text),
                        ui::footnote(n.as_str()),
                        ui::icon_button(Icon::X, Some(Message::DismissNotice)),
                    ]
                    .spacing(ui::SPACE_S)
                    .align_y(iced::Center),
                )
                .center_x(Fill)
                .padding([2, 8])
                .style(ui::bar_style),
            ]
            .into(),
        }
    }

    /// Sidebar, detail and inspector columns, with any sheet on top.
    fn main_window(&self) -> Element<'_, Message> {
        let mut columns = row![
            container(self.sidebar())
                .width(260)
                .height(Fill)
                .style(ui::sidebar_style),
            ui::vr(),
            column![self.toolbar(), ui::hr(), self.detail()].width(Fill),
        ];
        if self.show_inspector {
            columns = columns
                .push(ui::vr())
                .push(container(self.inspector_column()).width(330).height(Fill));
        }
        if !self.pane.is_sheet() {
            return columns.into();
        }
        self.sheet(columns.into())
    }

    /// The entries of the ⋯ menu: the open screen's session actions first, then
    /// Credentials, Settings, Lock and the inspector toggle. Entries that can't
    /// be used right now are left out.
    fn menu_entries(&self) -> Vec<MenuEntry> {
        let entry = |label: &str, command| MenuEntry {
            label: label.to_owned(),
            command,
        };
        let mut entries: Vec<MenuEntry> = self
            .active
            .and_then(|id| self.tab(id))
            .map(|tab| tab.menu_items(self.full_screen))
            .unwrap_or_default()
            .into_iter()
            .map(|i| MenuEntry {
                label: i.label,
                command: MenuCommand::Session(i.action),
            })
            .collect();
        // Full screen hides the window's own controls; only the session's stay.
        if self.full_screen {
            return entries;
        }
        if self.current_vault().is_some() {
            entries.push(entry("Credentials", MenuCommand::Credentials));
        }
        entries.push(entry("Settings", MenuCommand::Settings));
        if self.available_code().is_some() {
            entries.push(entry("Show Unsaved Recovery Key", MenuCommand::UnsavedKey));
        }
        if self.any_unlocked() {
            entries.push(entry("Lock", MenuCommand::Lock));
        }
        entries.push(entry(
            if self.show_inspector {
                "Hide Inspector"
            } else {
                "Show Inspector"
            },
            MenuCommand::Inspector,
        ));
        entries
    }

    /// The window's top bar: the open tabs (else the title) on the left, then
    /// Type Clipboard when the screen offers it and the ⋯ menu.
    fn toolbar(&self) -> Element<'_, Message> {
        let active = self.active.and_then(|id| self.tab(id));
        let left: Element<'_, Message> = if self.full_screen {
            space().width(Fill).into()
        } else if self.tabs.is_empty() && self.waiting.is_empty() {
            let title = self
                .selected()
                .map_or_else(|| "Halo".to_owned(), |(_, r)| r.name.clone());
            ui::headline(title).width(Fill).into()
        } else {
            self.tab_bar()
        };
        let mut bar = row![left].spacing(2).align_y(iced::Center);
        if active.is_some_and(Tab::view_only) {
            bar = bar.push(ui::icon(Icon::Lock, 13.0).style(ui::secondary_text));
        }
        if let (Some(tab), true) = (active, active.is_some_and(Tab::can_type_clipboard)) {
            // The symbol alone; its name shows on hover.
            let id = tab.id;
            bar = bar.push(iced::widget::tooltip(
                ui::icon_button(
                    Icon::ClipboardType,
                    Some(Message::Tab(
                        id,
                        TabMessage::Toolbar(tabs::ToolbarAction::TypeClipboard),
                    )),
                ),
                container(ui::caption("Type Clipboard"))
                    .padding([3, 6])
                    .style(ui::bar_style),
                iced::widget::tooltip::Position::Bottom,
            ));
        }
        // A pop-up list styled as a toolbar button; it is as wide as the labels need.
        bar = bar.push(
            row![
                ui::icon(Icon::Ellipsis, 15.0).style(ui::secondary_text),
                pick_list(self.menu_entries(), None::<MenuEntry>, Message::TopMenu)
                    .placeholder("More")
                    .width(200)
                    .text_size(ui::CALLOUT)
                    .padding([3, 6])
                    .style(ui::toolbar_menu_style),
            ]
            .spacing(2)
            .align_y(iced::Center),
        );
        container(bar)
            .padding([6, 12])
            .height(44)
            .align_y(iced::Center)
            .into()
    }

    /// The vault a vault-wide action (Credentials) acts on: the selection's,
    /// else the first unlocked one.
    fn current_vault(&self) -> Option<&str> {
        self.selected()
            .map(|(v, _)| v)
            .or_else(|| self.pane.vault())
            .filter(|v| {
                self.vault(v)
                    .is_some_and(|v| v.state == VaultState::Unlocked)
            })
            .or_else(|| {
                self.vaults
                    .iter()
                    .find(|v| v.state == VaultState::Unlocked)
                    .map(|v| v.entry.id.as_str())
            })
    }

    /// The Library button and the open (and waiting) tabs, scrolling sideways.
    fn tab_bar(&self) -> Element<'_, Message> {
        let mut bar = row![button(ui::icon_label(Icon::LibraryBig, "Library"))
            .padding([5, 10])
            .style(ui::tab(self.active.is_none()))
            .on_press(Message::SelectTab(None))]
        .spacing(4)
        .align_y(iced::Center);
        let close = |message: Message| {
            button(ui::icon(Icon::X, 11.0))
                .padding(2)
                .style(ui::plain)
                .on_press(message)
        };
        for tab in &self.tabs {
            let selected = self.active == Some(tab.id);
            bar = bar.push(
                button(
                    row![
                        ui::dot(tab.tone(), 8.0),
                        text(tab.title().to_owned()).size(ui::BODY),
                        close(Message::CloseTab(tab.id)),
                    ]
                    .spacing(6)
                    .align_y(iced::Center),
                )
                .padding(iced::Padding::from([3, 4]).left(10))
                .style(ui::tab(selected))
                .on_press(Message::SelectTab(Some(tab.id))),
            );
        }
        // Last launch's tabs, not connected: a click connects one.
        for (id, saved) in &self.waiting {
            let name = self
                .vault(&saved.vault)
                .and_then(|v| v.unlocked_core())
                .and_then(|c| c.node(saved.host.clone()).ok())
                .map_or_else(|| "Not connected".to_owned(), |r| r.name);
            bar = bar.push(
                button(
                    row![
                        ui::dot(ui::Tone::Idle, 8.0),
                        text(name).size(ui::BODY).style(ui::secondary_text),
                        close(Message::CloseWaiting(*id)),
                    ]
                    .spacing(6)
                    .align_y(iced::Center),
                )
                .padding(iced::Padding::from([3, 4]).left(10))
                .style(ui::tab(false))
                .on_press(Message::SelectWaiting(*id)),
            );
        }
        scrollable(bar)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(0).scroller_width(0),
            ))
            .width(Fill)
            .into()
    }

    /// The detail column: the open tab, else the selection's summary.
    fn detail(&self) -> Element<'_, Message> {
        if let Some(tab) = self.active.and_then(|id| self.tab(id)) {
            let id = tab.id;
            return container(tab.view().map(move |m| Message::Tab(id, m)))
                .width(Fill)
                .height(Fill)
                .style(ui::session_style)
                .into();
        }
        const NONE: &Pane = &Pane::Empty;
        let pane = if self.pane.is_sheet() {
            self.behind.as_ref().unwrap_or(NONE)
        } else {
            &self.pane
        };
        let content: Element<'_, Message> = match pane {
            Pane::Node {
                vault,
                row,
                endpoints,
            } => node_view(
                vault,
                row,
                endpoints,
                self.vault(vault).is_none_or(Vault::can_edit),
                self.show_inspector,
            ),
            Pane::Trash(p) => container(p.view().map(Message::TrashPane))
                .padding(ui::SPACE_L)
                .into(),
            _ if self.vaults.iter().any(|v| v.state == VaultState::Unlocked) => ui::unavailable(
                Icon::Monitor,
                "Select a computer",
                Some("Choose a computer in the sidebar to see its connections."),
            ),
            _ if self.vaults.is_empty() && !self.servers.is_empty() => ui::unavailable(
                Icon::Server,
                "No vaults on this device",
                Some("Open a server in Settings to add a vault."),
            ),
            _ => ui::unavailable(
                Icon::Lock,
                "Halo is locked",
                Some("Choose a vault in the sidebar to unlock it."),
            ),
        };
        container(content).width(Fill).height(Fill).into()
    }

    fn inspector_column(&self) -> Element<'_, Message> {
        match &self.inspector {
            Some(inspector) => inspector.view().map(Message::Inspector),
            None => ui::unavailable(Icon::PanelRight, "Nothing selected", None),
        }
    }

    /// The sheet for the current pane, over `base`.
    fn sheet<'a>(&'a self, base: Element<'a, Message>) -> Element<'a, Message> {
        let close = Some(("Cancel", Message::FormCancel));
        match &self.pane {
            Pane::Settings => ui::sheet(
                base,
                Some("Settings".into()),
                520.0,
                self.settings_view(),
                Some(ui::dialog_buttons(
                    None,
                    ui::primary_button("Done", Some(Message::FormCancel)),
                )),
            ),
            Pane::Unlock {
                vault,
                secret,
                recovery,
            } => {
                let name = self.vault(vault).map_or("", |v| v.entry.name.as_str());
                let submit = (!self.busy && !secret.is_empty()).then_some(Message::UnlockSubmit);
                let field = if *recovery {
                    ui::field("XXXXX-XXXXX-…", secret).font(Font::MONOSPACE)
                } else {
                    ui::field("Passphrase", secret).secure(true)
                }
                .id(UNLOCK_FIELD)
                .on_input(Message::UnlockSecret)
                .on_submit_maybe(submit.clone());
                let mut body = column![ui::section(
                    None,
                    vec![
                        ui::form_row(
                            "Use Recovery Key",
                            ui::switch(*recovery).on_toggle(Message::UnlockUseRecovery),
                        ),
                        ui::form_row(
                            if *recovery {
                                "Recovery Key"
                            } else {
                                "Passphrase"
                            },
                            field
                        ),
                    ],
                    None,
                ),]
                .spacing(ui::SPACE_S);
                if self.keyring_available && !self.settings.remember_keys {
                    body = body.push(ui::footnote(
                        "To skip this step at launch, turn on Remember Vault Keys in Settings.",
                    ));
                }
                ui::sheet(
                    base,
                    Some(format!("Unlock {name}")),
                    420.0,
                    body,
                    Some(ui::dialog_buttons(
                        close,
                        ui::primary_button(if self.busy { "Unlocking…" } else { "Unlock" }, submit),
                    )),
                )
            }
            Pane::NewFolder { name, .. } => ui::sheet(
                base,
                Some("New Folder".into()),
                400.0,
                ui::section(
                    None,
                    vec![ui::form_row(
                        "Name",
                        ui::field("Name", name)
                            .on_input(Message::FormName)
                            .on_submit(Message::FormSubmit),
                    )],
                    None,
                ),
                Some(ui::dialog_buttons(
                    close,
                    ui::primary_button("Create", Some(Message::FormSubmit)),
                )),
            ),
            Pane::NewHost {
                name,
                address,
                protocols,
                port,
                ..
            } => {
                let connections = PROTOCOLS
                    .into_iter()
                    .map(|p| {
                        row![
                            ui::tinted_icon(protocol_icon(p), 14.0),
                            text(protocol_name(p)).size(ui::BODY).width(Fill),
                            ui::switch(protocols.contains(&p))
                                .on_toggle(move |on| Message::FormProtocol(p, on)),
                        ]
                        .spacing(ui::SPACE_S)
                        .align_y(iced::Center)
                        .into()
                    })
                    .collect();
                ui::sheet(
                    base,
                    Some("New Computer".into()),
                    460.0,
                    column![
                        ui::section(
                            None,
                            vec![
                                ui::form_row(
                                    "Name",
                                    ui::field("Name", name).on_input(Message::FormName),
                                ),
                                ui::form_row(
                                    "Address",
                                    ui::field("host name or IP", address)
                                        .on_input(Message::FormAddress)
                                        .on_submit(Message::FormSubmit),
                                ),
                                ui::form_row(
                                    "Port",
                                    ui::field("Default", port)
                                        .on_input(Message::FormPort)
                                        .on_submit(Message::FormSubmit),
                                ),
                            ],
                            Some(
                                ui::footnote(
                                    "Leave Port empty to use each connection's usual port."
                                )
                                .into()
                            ),
                        ),
                        ui::section(Some("Connections"), connections, None),
                    ]
                    .spacing(ui::SPACE_L),
                    Some(ui::dialog_buttons(
                        close,
                        ui::primary_button("Create", Some(Message::FormSubmit)),
                    )),
                )
            }
            Pane::Guests(p) => ui::sheet(base, None, 480.0, p.view().map(Message::Guests), None),
            Pane::Credentials(p) => {
                ui::sheet(base, None, 560.0, p.view().map(Message::Credentials), None)
            }
            Pane::Move(p) => ui::sheet(base, None, 440.0, p.view().map(Message::Move), None),
            Pane::Vault(p) => ui::sheet(base, None, 540.0, p.view().map(Message::VaultPane), None),
            Pane::Server(p) => ui::sheet(base, None, 500.0, p.view().map(Message::Server), None),
            Pane::Members(p) => ui::sheet(base, None, 600.0, p.view().map(Message::Members), None),
            Pane::Recovery(p) => {
                ui::sheet(base, None, 600.0, p.view().map(Message::Recovery), None)
            }
            Pane::Empty | Pane::Node { .. } | Pane::Trash(_) => base,
        }
    }

    fn create_view<'a>(&'a self, form: &'a CreateForm) -> Element<'a, Message> {
        let ready = !self.busy && !form.passphrase.is_empty() && !form.name.trim().is_empty();
        let submit = ready.then_some(Message::CreateSubmit);
        let create = ui::primary_button(
            if self.busy {
                "Creating…"
            } else {
                "Create Vault"
            },
            submit.clone(),
        );
        let mut buttons = row![].spacing(ui::SPACE_S);
        if form.cancellable {
            buttons = buttons.push(ui::secondary_button("Cancel", Some(Message::CreateCancel)));
        }
        buttons = buttons.push(create);
        ui::screen(
            column![
                ui::tinted_icon(Icon::Monitor, 56.0),
                ui::large_title(if form.cancellable {
                    "New Vault"
                } else {
                    "Welcome to Halo"
                }),
                ui::body(
                    "Halo keeps your computers and their credentials in an encrypted vault. \
                     Choose a passphrase to protect it."
                )
                .align_x(iced::Center),
                container(ui::section(
                    None,
                    vec![
                        ui::form_row(
                            "Vault name",
                            ui::field("Halo", &form.name).on_input(Message::CreateName),
                        ),
                        ui::form_row(
                            "Passphrase",
                            ui::field("Required", &form.passphrase)
                                .secure(true)
                                .on_input(Message::CreatePassphrase),
                        ),
                        ui::form_row(
                            "Confirm",
                            ui::field("Type it again", &form.confirm)
                                .secure(true)
                                .on_input(Message::CreateConfirm)
                                .on_submit_maybe(submit),
                        ),
                    ],
                    None,
                ))
                .max_width(420),
                buttons,
            ]
            .align_x(iced::Center),
        )
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let mut list = column![].spacing(1).padding([4, 10]);
        if self.search.trim().is_empty() {
            for vault in &self.vaults {
                list = list.push(self.vault_header(vault));
                if vault.state != VaultState::Unlocked || vault.collapsed {
                    list = list.push(self.vault_status_rows(vault));
                    continue;
                }
                let id = &vault.entry.id;
                if !vault.favorites.is_empty() {
                    list = list.push(sidebar_label(Icon::Star, "Favorites", 0));
                    for f in &vault.favorites {
                        list = list.push(self.node_row(id, f, 1, None));
                    }
                }
                list = self.push_children(list, vault, None, 0);
                if vault.rows.get(&None).is_none_or(Vec::is_empty) {
                    list = list.push(container(ui::caption("No computers yet")).padding([4, 8]));
                }
                let trash_selected =
                    self.active.is_none() && matches!(&self.pane, Pane::Trash(p) if p.vault == *id);
                let mut trash = row![
                    ui::tinted_icon(Icon::Trash2, 14.0),
                    ui::body("Trash").width(Fill),
                ]
                .spacing(ui::SPACE_S)
                .align_y(iced::Center);
                if vault.trash_count > 0 {
                    trash = trash.push(ui::pill(vault.trash_count.to_string()));
                }
                list = list.push(
                    button(trash)
                        .width(Fill)
                        .padding([4, 8])
                        .style(ui::list_row(trash_selected))
                        .on_press(Message::OpenTrash(id.clone())),
                );
                if vault.is_server() {
                    list = list.push(
                        button(
                            row![ui::tinted_icon(Icon::Users, 14.0), ui::body("Members"),]
                                .spacing(ui::SPACE_S)
                                .align_y(iced::Center),
                        )
                        .width(Fill)
                        .padding([4, 8])
                        .style(ui::list_row(false))
                        .on_press(Message::OpenMembers(id.clone())),
                    );
                }
                list = list.push(space().height(ui::SPACE_S));
            }
        } else {
            for (vault, hit) in &self.hits {
                let path = if hit.path.is_empty() {
                    self.vault(vault)
                        .map(|v| v.entry.name.clone())
                        .unwrap_or_default()
                } else {
                    hit.path.join(" › ")
                };
                let selected = self.selected().is_some_and(|(_, r)| r.id == hit.row.id);
                list = list.push(
                    button(
                        row![
                            ui::tinted_icon(node_icon(&hit.row), 14.0),
                            column![ui::body(hit.row.name.as_str()), ui::caption(path)],
                        ]
                        .spacing(ui::SPACE_S)
                        .align_y(iced::Center),
                    )
                    .style(ui::list_row(selected))
                    .padding([4, 8])
                    .width(Fill)
                    .on_press(Message::SelectNode {
                        vault: vault.clone(),
                        id: hit.row.id.clone(),
                    }),
                );
            }
            if self.hits.is_empty() {
                list = list.push(container(ui::caption("No results")).padding([4, 8]));
            }
        }
        let editable = self
            .current_vault()
            .filter(|v| self.vault(v).is_some_and(Vault::can_edit))
            .map(str::to_owned);
        let search = text_input("Search connections", &self.search)
            .on_input(Message::Search)
            .size(ui::BODY)
            .padding(iced::Padding::from([4, 10]))
            .icon(text_input::Icon {
                font: ui::ICON_FONT,
                code_point: Icon::Search.unicode(),
                size: Some(12.into()),
                spacing: 6.0,
                side: text_input::Side::Left,
            })
            .style(ui::search_style);
        let mut search_row = row![search].spacing(2).align_y(iced::Center);
        if !self.search.is_empty() {
            search_row = search_row.push(ui::icon_button(
                Icon::CircleX,
                Some(Message::Search(String::new())),
            ));
        }
        search_row = search_row
            .push(ui::icon_button(
                Icon::FolderPlus,
                editable.clone().map(Message::NewFolder),
            ))
            .push(ui::icon_button(Icon::Plus, editable.map(Message::NewHost)));
        let mut c = column![
            container(search_row).padding([8, 10]),
            ui::scroll(list).height(Fill),
            container(
                row![button(ui::icon_label(Icon::SquarePlus, "New Vault"))
                    .padding([4, 6])
                    .style(ui::plain)
                    .on_press(Message::NewVault)]
                .spacing(4)
            )
            .padding([6, 10]),
        ];
        if let Some(footer) = self.sync_footer() {
            c = c.push(ui::hr()).push(footer);
        }
        c.into()
    }

    /// The sidebar's bottom line: how the servers are syncing.
    fn sync_footer(&self) -> Option<Element<'_, Message>> {
        if self.servers.is_empty() {
            return None;
        }
        let problems: Vec<String> = self
            .servers
            .iter()
            .map(|s| server::status_label(&s.status))
            .filter(|l| !l.is_empty())
            .collect();
        let (tone, label, glyph) = match problems.first() {
            None => (ui::Tone::Good, "Up to date".to_owned(), Icon::Cloud),
            Some(p) if p == "syncing" => (
                ui::Tone::Working,
                "Syncing…".to_owned(),
                Icon::CloudDownload,
            ),
            Some(p) => (ui::Tone::Attention, capitalized(p), Icon::CloudAlert),
        };
        Some(
            container(
                row![
                    ui::icon(glyph, ui::CALLOUT).style(ui::tone_text(tone)),
                    text(label).size(ui::SUBHEADLINE).style(ui::tone_text(tone)),
                ]
                .spacing(6)
                .align_y(iced::Center),
            )
            .padding([6, 16])
            .width(Fill)
            .into(),
        )
    }

    /// A row in the sidebar for a computer or folder.
    fn node_row<'a>(
        &'a self,
        vault: &str,
        r: &'a NodeRow,
        depth: u16,
        toggle: Option<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let selected = self.active.is_none() && self.selected().is_some_and(|(_, s)| s.id == r.id);
        let connected = self
            .tabs
            .iter()
            .any(|t| t.host == r.id && t.tone() == ui::Tone::Good);
        let mut label = row![
            ui::tinted_icon(node_icon(r), 14.0),
            ui::body(r.name.as_str()),
        ]
        .spacing(ui::SPACE_S)
        .align_y(iced::Center);
        if connected {
            label = label.push(ui::dot(ui::Tone::Good, 7.0));
        }
        if r.favorite {
            label = label.push(
                ui::icon(Icon::Star, 10.0).style(|_: &iced::Theme| text::Style {
                    color: Some(iced::Color::from_rgb8(0xFF, 0xCC, 0x00)),
                }),
            );
        }
        label = label.push(space::horizontal());
        if let Some(address) = r.address.as_deref() {
            label = label.push(ui::caption(address).wrapping(text::Wrapping::None));
        }
        row![
            space().width(f32::from(depth) * 16.0),
            toggle.unwrap_or_else(|| space().width(16).into()),
            button(label)
                .style(ui::list_row(selected))
                .width(Fill)
                .padding([4, 6])
                .on_press(Message::SelectNode {
                    vault: vault.to_owned(),
                    id: r.id.clone(),
                }),
        ]
        .align_y(iced::Center)
        .into()
    }

    /// A vault's section header: disclosure, kind, name and status.
    fn vault_header<'a>(&'a self, vault: &'a Vault) -> Element<'a, Message> {
        let (status, tone) = match (vault.state, &vault.error) {
            (_, Some(_)) => ("Can't open".to_owned(), ui::Tone::Problem),
            (VaultState::Unlocked, _) if vault.is_server() => {
                (capitalized(&self.sync_label(vault)), ui::Tone::Idle)
            }
            (VaultState::Unlocked, _) => (String::new(), ui::Tone::Idle),
            (VaultState::Locked, _) => (String::new(), ui::Tone::Idle),
            (VaultState::NoVault, _) => ("Not set up".into(), ui::Tone::Idle),
            (VaultState::Failed, _) => ("Failed".into(), ui::Tone::Problem),
        };
        let id = vault.entry.id.clone();
        let unlocked = vault.state == VaultState::Unlocked;
        // An unlocked vault's name opens its settings; a locked one's, the unlock form.
        let open = if unlocked {
            Message::OpenVault(id.clone())
        } else {
            Message::VaultClicked(id.clone())
        };
        let kind = match vault.entry.kind {
            VaultKind::Icloud => Icon::Cloud,
            VaultKind::Local => Icon::HardDrive,
            VaultKind::Server { .. } => Icon::Server,
        };
        let mut name = row![
            ui::icon(kind, 12.0).style(ui::secondary_text),
            text(vault.entry.name.as_str())
                .size(ui::SUBHEADLINE)
                .font(ui::bold())
                .style(ui::secondary_text),
        ]
        .spacing(6)
        .align_y(iced::Center);
        if unlocked && !vault.can_edit() {
            name = name.push(ui::pill("View only"));
        }
        if !status.is_empty() {
            name = name.push(text(status).size(ui::CAPTION).style(ui::tone_text(tone)));
        }
        let chevron = if vault.collapsed || !unlocked {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        row![
            button(name)
                .style(ui::plain)
                .padding([4, 4])
                .width(Fill)
                .on_press(open),
            button(ui::icon(chevron, 11.0))
                .padding([4, 6])
                .style(ui::plain)
                .on_press_maybe(unlocked.then(|| Message::ToggleVault(id))),
        ]
        .padding(iced::Padding::ZERO.top(6))
        .align_y(iced::Center)
        .into()
    }

    /// What a vault that isn't open shows under its header.
    fn vault_status_rows<'a>(&'a self, vault: &'a Vault) -> Element<'a, Message> {
        let id = vault.entry.id.clone();
        match (vault.state, &vault.error) {
            (VaultState::Unlocked, _) => space().height(ui::SPACE_XS).into(),
            (_, Some(_)) | (VaultState::Failed, _) => row![
                ui::icon(Icon::TriangleAlert, 12.0).style(|t: &iced::Theme| text::Style {
                    color: Some(t.palette().warning),
                }),
                text(format!("Can't open {}", vault.entry.name))
                    .size(ui::CALLOUT)
                    .style(|t: &iced::Theme| text::Style {
                        color: Some(t.palette().warning),
                    }),
            ]
            .spacing(6)
            .padding([4, 8])
            .into(),
            (VaultState::NoVault, _) => sidebar_label(Icon::FolderX, "Not set up", 0),
            (VaultState::Locked, _) => column![
                row![
                    ui::icon(Icon::Lock, 12.0).style(ui::secondary_text),
                    ui::footnote("Locked"),
                ]
                .spacing(6)
                .align_y(iced::Center)
                .padding([4, 8]),
                container(ui::link_button("Unlock…", Some(Message::VaultClicked(id))))
                    .padding([0, 28]),
                space().height(ui::SPACE_S),
            ]
            .into(),
        }
    }

    fn push_children<'a>(
        &'a self,
        mut list: iced::widget::Column<'a, Message>,
        vault: &'a Vault,
        parent: Option<String>,
        depth: u16,
    ) -> iced::widget::Column<'a, Message> {
        let Some(rows) = vault.rows.get(&parent) else {
            return list;
        };
        for r in rows {
            let expanded = vault.expanded.contains(&r.id);
            let toggle = (r.kind == NodeKindTag::Folder && r.has_children).then(|| {
                button(ui::icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    10.0,
                ))
                .style(ui::plain)
                .padding([3, 3])
                .width(16)
                .on_press(Message::ToggleFolder {
                    vault: vault.entry.id.clone(),
                    id: r.id.clone(),
                })
                .into()
            });
            list = list.push(self.node_row(&vault.entry.id, r, depth, toggle));
            if expanded {
                list = self.push_children(list, vault, Some(r.id.clone()), depth + 1);
            }
        }
        list
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let minutes = self.settings.auto_lock_minutes;
        let choices = [0, 1, 5, 15, 30, 60].map(AutoLockChoice);
        let security = ui::section(
            Some("Security"),
            vec![ui::form_row(
                "Lock vaults after",
                pick_list(choices, Some(AutoLockChoice(minutes)), |m| {
                    Message::AutoLock(m.0)
                })
                .text_size(ui::BODY)
                .padding([3, 8])
                .style(ui::menu_style),
            )],
            Some(
                ui::footnote(
                    "Counted from the last key press, click or scroll in Halo. Open \
                     connections keep running while their vault is locked.",
                )
                .into(),
            ),
        );
        let mut remember = ui::switch(self.settings.remember_keys);
        if self.keyring_available {
            remember = remember.on_toggle(Message::RememberKeys);
        }
        let keys_note = if !self.keyring_available {
            "The system keyring isn't available, so Halo asks for your passphrase each time."
        } else {
            "Keeps vault and server account keys in the system keyring, so vaults unlock \
             when Halo starts. Anyone using your device account could then open your vaults. \
             Turning this off removes those keys and keeps servers signed in."
        };
        let keys = ui::section(
            Some("Vault Keys"),
            vec![ui::form_row("Remember vault keys", remember)],
            Some(ui::footnote(keys_note).into()),
        );
        let mut server_rows: Vec<Element<'_, Message>> = self
            .servers
            .iter()
            .map(|s| {
                let label = server::status_label(&s.status);
                row![
                    ui::tinted_icon(Icon::Server, 14.0),
                    column![
                        ui::body(format!("{} on {}", s.info.username, s.info.host)),
                        ui::caption(if label.is_empty() {
                            "Up to date".to_owned()
                        } else {
                            capitalized(&label)
                        }),
                    ]
                    .width(Fill),
                    ui::secondary_button("Open", Some(Message::OpenServer(s.id().to_owned()))),
                ]
                .spacing(ui::SPACE_S)
                .align_y(iced::Center)
                .into()
            })
            .collect();
        server_rows
            .push(ui::link_button("Sign In to a Server…", Some(Message::SignInServer)).into());
        let servers = ui::section(
            Some("Servers"),
            server_rows,
            self.servers.is_empty().then(|| {
                ui::footnote(
                    "A Halo server syncs vaults between your devices, encrypted with your \
                     Halo passphrase.",
                )
                .into()
            }),
        );
        column![security, keys, servers].spacing(ui::SPACE_L).into()
    }
}

/// A non-selectable label row in the sidebar (Favorites, Not set up).
fn sidebar_label<'a>(i: Icon, label: &'a str, depth: u16) -> Element<'a, Message> {
    row![
        space().width(f32::from(depth) * 16.0 + 16.0),
        row![ui::tinted_icon(i, 14.0), ui::body(label)]
            .spacing(ui::SPACE_S)
            .align_y(iced::Center)
            .padding([4, 6]),
    ]
    .into()
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The sidebar symbol of a computer or folder.
fn node_icon(row: &NodeRow) -> Icon {
    match row.kind {
        NodeKindTag::Folder => Icon::Folder,
        NodeKindTag::Host => Icon::Monitor,
    }
}

/// Each connection type's symbol (the Mac's SF Symbols, in Lucide).
pub(crate) fn protocol_icon(p: ProtocolTag) -> Icon {
    match p {
        ProtocolTag::Rdp => Icon::PcCase,
        ProtocolTag::Ssh => Icon::SquareTerminal,
        ProtocolTag::Vnc => Icon::Monitor,
        ProtocolTag::ScreenSharing => Icon::AppWindowMac,
        ProtocolTag::Proxmox => Icon::Server,
        ProtocolTag::PiKvm => Icon::Cpu,
    }
}

fn recovery_view<'a>(owner: &KeyOwner, code: &'a str) -> Element<'a, Message> {
    let (title, note) = match owner {
        KeyOwner::Vault(_) => (
            "Your Vault Recovery Key",
            "Use this key if you forget the vault passphrase.".to_owned(),
        ),
        KeyOwner::Account(_) => (
            "Your Account Recovery Key",
            "Use this key if you forget your Halo account passphrase.".to_owned(),
        ),
        KeyOwner::Backup { path, .. } => (
            "Backup Recovery Key",
            format!("This key unlocks only the backup at {path}."),
        ),
    };
    ui::screen(
        column![
            ui::tinted_icon(Icon::KeyRound, 48.0),
            ui::large_title(title),
            ui::body(format!(
                "{note} Save it now. Halo won't show it again after you confirm."
            ))
            .align_x(iced::Center),
            container(text(code).font(Font::MONOSPACE).size(17))
                .padding([12, 16])
                .style(ui::code_style),
            row![
                ui::secondary_button("Copy", Some(Message::CopyRecoveryKey)),
                ui::primary_button(
                    "I've Saved My Recovery Key",
                    Some(Message::RecoveryKeySaved)
                ),
            ]
            .spacing(ui::SPACE_S),
        ]
        .align_x(iced::Center),
    )
}

/// What a computer's details show about one connection beyond its row.
#[derive(Debug, Clone, Default)]
struct EndpointInfo {
    port: Option<i64>,
    /// Proxmox VE: the guest it opens, once chosen.
    guest: Option<ProxmoxGuestRecord>,
}

fn endpoint_info(core: &HaloCore, row: &NodeRow) -> HashMap<String, EndpointInfo> {
    row.endpoints
        .iter()
        .map(|e| {
            let target = Target::Endpoint {
                host: row.id.clone(),
                endpoint: e.id.clone(),
            };
            let port = core.inspector(target).ok().and_then(|model| {
                model
                    .sections
                    .iter()
                    .flat_map(|s| &s.fields)
                    .find(|f| f.key == "port")
                    .and_then(|f| match f.value {
                        FieldValue::Integer { value } => Some(value),
                        _ => None,
                    })
            });
            let guest = (e.protocol == ProtocolTag::Proxmox)
                .then(|| {
                    core.proxmox_guest(row.id.clone(), e.id.clone())
                        .ok()
                        .flatten()
                })
                .flatten();
            (e.id.clone(), EndpointInfo { port, guest })
        })
        .collect()
}

/// The detail column's summary of the selected computer or folder, as the
/// Mac shows it before a tab is open: its symbol, name and address, a Connect
/// button per connection, and its actions. `can_edit`: false for a shared
/// vault's Viewer, who sees details only.
fn node_view<'a>(
    vault: &'a str,
    row: &'a NodeRow,
    info: &'a HashMap<String, EndpointInfo>,
    can_edit: bool,
    inspector_shown: bool,
) -> Element<'a, Message> {
    let mut details = column![
        ui::tinted_icon(node_icon(row), 48.0),
        text(row.name.as_str()).size(ui::TITLE).font(ui::bold()),
    ]
    .spacing(ui::SPACE_S)
    .align_x(iced::Center);
    match row.kind {
        NodeKindTag::Folder => details = details.push(ui::footnote("Folder")),
        NodeKindTag::Host => {
            details = details.push(ui::footnote(row.address.as_deref().unwrap_or("No address")));
            let mut endpoints = column![].spacing(ui::SPACE_M).align_x(iced::Center);
            for e in &row.endpoints {
                let extra = info.get(&e.id).cloned().unwrap_or_default();
                let proxmox = e.protocol == ProtocolTag::Proxmox;
                // A Proxmox connection opens a guest's console: it needs one chosen.
                let connectable = !proxmox || extra.guest.is_some();
                let connect = connectable.then(|| Message::Connect {
                    vault: vault.to_owned(),
                    host: row.id.clone(),
                    endpoint: e.id.clone(),
                    host_name: match &extra.guest {
                        Some(g) => g.name.clone().unwrap_or_else(|| row.name.clone()),
                        None => row.name.clone(),
                    },
                    protocol: e.protocol,
                });
                let name = match &e.label {
                    Some(label) => format!("Connect with {} ({label})", protocol_name(e.protocol)),
                    None => format!("Connect with {}", protocol_name(e.protocol)),
                };
                let mut item = column![button(
                    row![
                        ui::icon(protocol_icon(e.protocol), ui::BODY),
                        text(name).size(ui::BODY),
                    ]
                    .spacing(6)
                    .align_y(iced::Center),
                )
                .padding([5, 14])
                .style(ui::prominent)
                .on_press_maybe(connect)]
                .spacing(4)
                .align_x(iced::Center);
                let mut notes = Vec::new();
                if let Some(port) = extra.port {
                    notes.push(format!("Port {port}"));
                }
                if e.is_default && row.endpoints.len() > 1 {
                    notes.push("Default".to_owned());
                }
                if proxmox {
                    notes.push(match &extra.guest {
                        Some(g) => format!("Guest: {}", guests::label(g)),
                        None => "No guest chosen".to_owned(),
                    });
                }
                if !notes.is_empty() {
                    item = item.push(ui::caption(notes.join(" · ")));
                }
                if proxmox {
                    item = item.push(ui::link_button(
                        "Choose Guest…",
                        Some(Message::ChooseGuest {
                            vault: vault.to_owned(),
                            host: row.id.clone(),
                            endpoint: e.id.clone(),
                        }),
                    ));
                }
                endpoints = endpoints.push(item);
            }
            if row.endpoints.is_empty() {
                endpoints = endpoints.push(ui::footnote(
                    "No connections yet. Add one in the inspector.",
                ));
            }
            details = details.push(space().height(ui::SPACE_S)).push(endpoints);
        }
    }
    let (vault_id, id) = (vault.to_owned(), row.id.clone());
    let mut actions = row![].spacing(ui::SPACE_S);
    if !inspector_shown {
        actions = actions.push(
            button(ui::icon_label(
                Icon::PanelRight,
                if can_edit { "Edit" } else { "Details" },
            ))
            .padding([3, 10])
            .style(ui::bordered)
            .on_press(Message::EditNode {
                vault: vault_id.clone(),
                id: id.clone(),
            }),
        );
    }
    actions = actions.push(
        button(ui::icon_label(
            if row.favorite {
                Icon::StarOff
            } else {
                Icon::Star
            },
            if row.favorite {
                "Unfavorite"
            } else {
                "Favorite"
            },
        ))
        .padding([3, 10])
        .style(ui::bordered)
        .on_press(Message::Favorite {
            vault: vault_id.clone(),
            id: id.clone(),
            on: !row.favorite,
        }),
    );
    if can_edit {
        actions = actions
            .push(
                button(ui::icon_label(Icon::FolderInput, "Move…"))
                    .padding([3, 10])
                    .style(ui::bordered)
                    .on_press(Message::MoveNode {
                        vault: vault_id.clone(),
                        id: id.clone(),
                    }),
            )
            .push(
                button(ui::icon_label(Icon::Trash2, "Move to Trash"))
                    .padding([3, 10])
                    .style(ui::destructive)
                    .on_press(Message::Trash {
                        vault: vault_id,
                        id,
                    }),
            );
    }
    details = details
        .push(space().height(ui::SPACE_L))
        .push(actions.wrap().vertical_spacing(ui::SPACE_S));
    // Centred like the Mac's placeholder, scrolling only when it doesn't fit.
    iced::widget::center(
        ui::scroll(
            container(details.max_width(480))
                .center_x(Fill)
                .padding(ui::SPACE_XL),
        )
        .height(iced::Length::Shrink),
    )
    .into()
}

/// The keyboard layout for RDP, as a BCP-47 tag from the locale
/// (`en_GB.UTF-8` is `en-GB`); `en-US` when there's none.
fn keyboard_layout() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|var| std::env::var(var).ok())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .and_then(|v| {
            let tag = v.split(['.', '@']).next()?.replace('_', "-");
            (tag.len() >= 2).then_some(tag)
        })
        .unwrap_or_else(|| "en-US".into())
}

/// Sets the port of every connection on a computer.
fn set_port(core: &HaloCore, host: &str, port: u16) -> Result<(), String> {
    let row = core.node(host.to_owned()).map_err(|e| e.to_string())?;
    for endpoint in row.endpoints {
        core.set_field(
            Target::Endpoint {
                host: host.to_owned(),
                endpoint: endpoint.id,
            },
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer {
                    value: i64::from(port),
                },
            },
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// An auto-lock choice in minutes, for its pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AutoLockChoice(u32);

impl std::fmt::Display for AutoLockChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            0 => f.write_str("Never"),
            1 => f.write_str("1 minute"),
            60 => f.write_str("1 hour"),
            n => write!(f, "{n} minutes"),
        }
    }
}

/// Whether the network is up (Linux: a default route exists), each time that
/// changes. Waiting reconnects retry at once when it comes back.
fn network() -> impl iced::futures::Stream<Item = bool> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    std::thread::Builder::new()
        .name("halo-network".into())
        .spawn(move || {
            let up = || {
                std::fs::read_to_string("/proc/net/route").map_or(true, |routes| {
                    // A destination of 00000000 is a default route.
                    routes
                        .lines()
                        .skip(1)
                        .any(|l| l.split_whitespace().nth(1) == Some("00000000"))
                })
            };
            let mut last = up();
            while !tx.is_closed() {
                std::thread::sleep(std::time::Duration::from_secs(3));
                let now = up();
                if now != last {
                    last = now;
                    if tx.try_send(now).is_err_and(|e| e.is_disconnected()) {
                        return;
                    }
                }
            }
        })
        .expect("couldn't start the network watcher");
    rx
}

/// A tick every 15 seconds, for auto-lock; the thread ends with the subscription.
fn ticks() -> impl iced::futures::Stream<Item = ()> {
    let (mut tx, rx) = iced::futures::channel::mpsc::channel(1);
    std::thread::Builder::new()
        .name("halo-auto-lock".into())
        .spawn(move || {
            while !tx.is_closed() {
                std::thread::sleep(std::time::Duration::from_secs(15));
                if tx.try_send(()).is_err_and(|e| e.is_disconnected()) {
                    return;
                }
            }
        })
        .expect("couldn't start the auto-lock timer");
    rx
}

/// Opens the registry and every vault's core, unlocking each with its saved key.
/// What opening Halo's data found.
#[derive(Clone)]
pub struct Loaded {
    registry: Arc<VaultRegistry>,
    opened: Vec<Opened>,
    servers: Vec<Server>,
    notices: Vec<String>,
}

fn open_all(root: &std::path::Path, keys: KeyStore, events: &Events) -> Result<Loaded, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let registry =
        VaultRegistry::open(root.to_string_lossy().into_owned()).map_err(|e| e.to_string())?;
    let opened = registry
        .vaults()
        .into_iter()
        .map(|entry| {
            let core = registry.core(entry.id.clone()).map_err(|e| e.to_string());
            let mut notice = None;
            if let Ok(core) = &core {
                let server = matches!(entry.kind, VaultKind::Server { .. });
                if core.state() == VaultState::Locked && !server {
                    match keys.load(&entry.id) {
                        Ok(Some(key)) => {
                            // A wrong key (an old item) just leaves the vault locked.
                            if core.unlock_with_key(key.to_vec()).is_ok() {
                                // A daily snapshot, as the Mac app takes after an unlock.
                                let _ = core.snapshot_if_due();
                            }
                        }
                        Ok(None) => {}
                        Err(e) => notice = Some(format!("couldn't read the saved key ({e})")),
                    }
                }
            }
            Opened {
                entry,
                core,
                notice,
            }
        })
        .collect();
    // Server accounts reconnect, and open their vaults if the key pair's key is kept.
    let (servers, notices) = server::resume_all(&registry, events, keys);
    Ok(Loaded {
        registry,
        opened,
        servers,
        notices,
    })
}

/// Registers and creates a Local vault, saving its key. A vault that fails to create is
/// unregistered again.
fn create_vault(
    registry: &VaultRegistry,
    keys: KeyStore,
    name: String,
    passphrase: String,
) -> Result<Created, String> {
    let entry = registry.create_local(name).map_err(|e| e.to_string())?;
    let core = match registry.core(entry.id.clone()) {
        Ok(core) => core,
        Err(e) => {
            let _ = registry.remove(entry.id.clone(), true);
            return Err(e.to_string());
        }
    };
    match core.create_vault(passphrase) {
        Ok(mut info) => {
            // The encrypted name, so a backup or another device gets it too.
            let _ = core.set_vault_name(entry.name.clone());
            let key_error = keys.save(&entry.id, &info.key.bytes).err();
            let code = info.recovery_code.clone();
            info.zeroize();
            Ok(Created {
                entry,
                core,
                code,
                key_error,
            })
        }
        Err(e) => {
            if core.state() == VaultState::NoVault {
                let _ = registry.remove(entry.id.clone(), true);
            }
            Err(e.to_string())
        }
    }
}

/// Unlocks with a passphrase or Recovery Key; returns why the key wasn't saved, if it wasn't.
fn unlock(
    core: &HaloCore,
    keys: KeyStore,
    vault_id: &str,
    secret: String,
    recovery: bool,
) -> Result<Option<String>, String> {
    let mut handoff = if recovery {
        core.unlock_with_recovery(secret)
    } else {
        core.unlock_with_passphrase(secret)
    }
    .map_err(|e| e.to_string())?;
    let _ = core.snapshot_if_due();
    let saved = keys.save(vault_id, &handoff.bytes);
    handoff.zeroize();
    Ok(saved.err())
}

/// What a ⋯ menu entry does.
#[derive(Debug, Clone, PartialEq)]
enum MenuCommand {
    /// An action of the open screen, sent to its tab.
    Session(tabs::ToolbarAction),
    Credentials,
    Settings,
    UnsavedKey,
    Lock,
    Inspector,
}

/// An entry of the top bar's ⋯ menu.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuEntry {
    label: String,
    command: MenuCommand,
}

impl std::fmt::Display for MenuEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSPHRASE: &str = "correct horse battery staple 42";

    fn idle_tick(app: &mut App) {
        app.settings.auto_lock_minutes = 1;
        app.last_activity = std::time::Instant::now() - std::time::Duration::from_secs(61);
        let _ = app.handle(Message::Tick);
    }

    #[test]
    fn collapsed_hosts_can_be_selected_and_restored_after_guest_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::initial(dir.path().to_owned());
        let loaded = open_all(dir.path(), KeyStore::Off, &app.events).unwrap();
        let created = create_vault(
            &loaded.registry,
            KeyStore::Off,
            "Home".into(),
            PASSPHRASE.into(),
        )
        .unwrap();
        let vault = created.entry.id.clone();
        let core = &created.core;
        let folder = core
            .create_folder(None, "Lab".into(), Position::End)
            .unwrap();
        let host = core
            .create_host(
                Some(folder.clone()),
                "cluster".into(),
                "10.0.0.2".into(),
                vec![ProtocolTag::Proxmox],
                Position::End,
            )
            .unwrap();
        let endpoint = core.node(host.clone()).unwrap().endpoints[0].id.clone();
        core.set_favorite(vec![host.clone()], true).unwrap();
        let _ = app.handle(Message::Loaded(Ok(loaded)));
        let _ = app.handle(Message::Created(Ok(created)));
        let _ = app.handle(Message::RecoveryKeySaved);
        let v = app.vault(&vault).unwrap();
        assert!(!v.rows.contains_key(&Some(folder)));
        let favorite = v.favorites[0].id.clone();
        let _ = app.handle(Message::SelectNode {
            vault: vault.clone(),
            id: favorite,
        });
        assert_eq!(app.selected().unwrap().1.id, host);
        let _ = app.handle(Message::SelectNode {
            vault: vault.clone(),
            id: "missing".into(),
        });
        assert!(app.selected().is_none());
        let _ = app.handle(Message::Search("cluster".into()));
        let id = app.hits[0].1.row.id.clone();
        let _ = app.handle(Message::SelectNode {
            vault: vault.clone(),
            id,
        });
        assert_eq!(app.selected().unwrap().1.id, host);
        let _ = app.handle(Message::ChooseGuest {
            vault,
            host: host.clone(),
            endpoint,
        });
        assert!(matches!(app.pane, Pane::Guests(_)));
        let _ = app.handle(Message::Guests(GuestMessage::Cancel));
        assert!(matches!(app.pane, Pane::Node { .. }));
        assert_eq!(app.selected().unwrap().1.id, host);
    }

    #[test]
    fn sign_out_returns_to_settings_and_keeps_revocation_warning() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::initial(dir.path().to_owned());
        app.registry =
            Some(VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap());
        let _ = app.handle(Message::SignInServer);
        let _ = app.handle(Message::Server(ServerMessage::SignOut));
        let result = app.pane_result();
        let done = || {
            result(Message::Server(ServerMessage::SignedOut {
                account: "account".into(),
                revoked: false,
            }))
        };
        let _ = app.handle(done());
        assert!(matches!(app.pane, Pane::Settings));
        assert!(app
            .notice
            .as_deref()
            .unwrap()
            .contains("Remove this device"));
        let _ = app.handle(Message::SignInServer);
        app.notice = None;
        let _ = app.handle(done());
        assert!(matches!(app.pane, Pane::Server(_)));
        assert!(app
            .notice
            .as_deref()
            .unwrap()
            .contains("Remove this device"));
    }

    #[test]
    fn a_late_completion_cannot_navigate_a_reopened_pane() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::initial(dir.path().to_owned());
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let id = registry.create_local("Home".into()).unwrap().id;
        app.registry = Some(registry);
        app.reload_vaults();
        let _ = app.handle(Message::OpenVault(id.clone()));
        let old = app.pane_result();
        let _ = app.handle(Message::LockAll);
        let _ = app.handle(Message::OpenVault(id.clone()));
        let current = app.pane_result();
        let finished = |result| Message::VaultPane(VaultMessage::Finished(Ok(result)));
        let _ = app.handle(old(vault_code("unsaved", None)));
        assert_eq!(
            app.pending_codes
                .get(&KeyOwner::Vault(id.clone()))
                .unwrap()
                .as_str(),
            "unsaved"
        );
        let _ = app.handle(old(finished(vault::Finish::Restored)));
        assert!(matches!(app.pane, Pane::Vault(_)));
        let _ = app.handle(current(finished(vault::Finish::Restored)));
        assert!(matches!(&app.pane, Pane::Unlock { vault, .. } if vault == &id));
    }

    #[test]
    fn lock_hides_the_code_until_unlock_and_discards_search_and_covered_trash() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::initial(dir.path().to_owned());
        let loaded = open_all(dir.path(), KeyStore::Off, &app.events).unwrap();
        let created = create_vault(
            &loaded.registry,
            KeyStore::Off,
            "Home".into(),
            PASSPHRASE.into(),
        )
        .unwrap();
        let id = created.entry.id.clone();
        let code = created.code.clone();
        let core = created.core.clone();
        let _ = app.handle(Message::Loaded(Ok(loaded)));
        let _ = app.handle(Message::Created(Ok(created)));
        assert_eq!(app.visible_code(), Some(code.as_str()));
        idle_tick(&mut app);
        assert_eq!(core.state(), VaultState::Locked);
        assert!(app.visible_code().is_none());
        assert_eq!(app.handle(Message::CopyRecoveryKey).units(), 0);
        let _ = app.handle(Message::RecoveryKeySaved);
        let _ = app.handle(Message::Unlocked {
            vault: id.clone(),
            result: Err("wrong".into()),
        });
        assert!(app.visible_code().is_none());
        let result = unlock(&core, KeyStore::Off, &id, PASSPHRASE.into(), false);
        let _ = app.handle(Message::Unlocked {
            vault: id.clone(),
            result,
        });
        assert_eq!(app.visible_code(), Some(code.as_str()));
        let _ = app.handle(Message::RecoveryKeySaved);
        assert!(app.pending_codes.is_empty());

        core.create_host(
            None,
            "private".into(),
            "10.0.0.2".into(),
            vec![ProtocolTag::Ssh],
            Position::End,
        )
        .unwrap();
        let _ = app.handle(Message::Search("private".into()));
        assert!(!app.hits.is_empty());
        app.show(Pane::Trash(TrashPane::open(id, core)));
        app.show(Pane::Settings);
        assert!(matches!(app.behind, Some(Pane::Trash(_))));
        let _ = app.handle(Message::LockAll);
        assert!(app.search.is_empty() && app.hits.is_empty());
        assert!(matches!(app.pane, Pane::Empty) && app.behind.is_none());
    }

    #[test]
    fn locking_a_vault_pane_keeps_the_regenerated_key_until_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::initial(dir.path().to_owned());
        let loaded = open_all(dir.path(), KeyStore::Off, &app.events).unwrap();
        let created = create_vault(
            &loaded.registry,
            KeyStore::Off,
            "Home".into(),
            PASSPHRASE.into(),
        )
        .unwrap();
        let id = created.entry.id.clone();
        let core = created.core.clone();
        let _ = app.handle(Message::Loaded(Ok(loaded)));
        let _ = app.handle(Message::Created(Ok(created)));
        let _ = app.handle(Message::RecoveryKeySaved);
        let _ = app.handle(Message::OpenVault(id.clone()));
        let late = app.pane_result();
        let code = core.regenerate_recovery_key(PASSPHRASE.into()).unwrap();
        let _ = app.handle(vault_code(&code, None));
        idle_tick(&mut app);
        assert!(app.visible_code().is_none());
        assert_eq!(
            app.handle(Message::VaultPane(VaultMessage::Copy)).units(),
            0
        );
        let result = unlock(&core, KeyStore::Off, &id, PASSPHRASE.into(), false);
        let _ = app.handle(Message::Unlocked { vault: id, result });
        assert_eq!(app.visible_code(), Some(code.as_str()));
        let _ = app.handle(Message::RecoveryKeySaved);
        assert!(app.pending_codes.is_empty());

        let _ = app.handle(late(vault_code("late", None)));
        assert!(matches!(app.screen, Screen::Main));
        let entry = app
            .menu_entries()
            .into_iter()
            .find(|e| e.command == MenuCommand::UnsavedKey)
            .unwrap();
        let _ = app.handle(Message::TopMenu(entry));
        assert_eq!(app.visible_code(), Some("late"));
    }

    fn vault_code(code: &str, backup: Option<&str>) -> Message {
        Message::VaultPane(VaultMessage::Finished(Ok(vault::Finish::RecoveryKey(
            vault::RecoveryKey {
                code: Zeroizing::new(code.into()),
                backup: backup.map(str::to_owned),
            },
        ))))
    }

    async fn app_with_account(
        dir: &tempfile::TempDir,
        server: &halo_server_testserver::TestHaloServer,
    ) -> (App, String) {
        use halo_server_testserver::{next_code, PASSWORD, USERNAME};
        let mut app = App::initial(dir.path().to_owned());
        app.keyring_available = false;
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        app.registry = Some(registry.clone());
        app.busy = false;
        app.screen = Screen::Main;
        let request = halo_ffi::ServerSignIn {
            url: server.url(),
            username: USERNAME.into(),
            password: PASSWORD.into(),
            totp: next_code(&server.state).await,
            device_name: "test".into(),
            platform: "Linux".into(),
        };
        let r = registry.clone();
        let signed_in = blocking(move || server::sign_in(r, request, false)).await;
        let _ = app.handle(Message::SignInServer);
        let _ = app.handle(Message::Server(ServerMessage::SignedIn(signed_in)));
        let account = app.servers[0].account.clone();
        let a = account.clone();
        let setup = blocking(move || server::set_up_key_pair(&a, KeyStore::Off, PASSPHRASE.into()))
            .await
            .unwrap();
        let code = setup.0.clone();
        let result = app.pane_result();
        let _ = app.handle(result(Message::Server(ServerMessage::KeyPairSetUp(Ok(
            setup,
        )))));
        (app, code)
    }

    async fn unlock_account(app: &mut App) {
        let registry = app.registry.clone().unwrap();
        let account = app.servers[0].account.clone();
        let _ = app.handle(Message::OpenServer(account.info().account_id));
        let result = blocking(move || {
            server::unlock_key_pair(&registry, &account, KeyStore::Off, PASSPHRASE.into(), false)
        })
        .await;
        let _ = app.handle(Message::Server(ServerMessage::KeyPairDone(result)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn account_without_vaults_can_lock_and_resume_its_recovery_key() {
        let server = halo_server_testserver::TestHaloServer::start(0)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut app, code) = app_with_account(&dir, &server).await;
        let account = app.servers[0].account.clone();
        assert!(app.vaults.is_empty());
        assert!(app
            .menu_entries()
            .iter()
            .any(|e| e.command == MenuCommand::Lock));
        idle_tick(&mut app);
        assert!(!account.info().key_pair_unlocked);
        assert!(!app.any_unlocked());
        assert!(!app
            .menu_entries()
            .iter()
            .any(|e| e.command == MenuCommand::Lock));
        assert!(matches!(app.pane, Pane::Empty));
        assert!(app.visible_code().is_none());
        unlock_account(&mut app).await;
        assert_eq!(app.visible_code(), Some(code.as_str()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lock_keeps_a_lost_account_key_shown_or_still_in_flight() {
        let server = halo_server_testserver::TestHaloServer::start(0)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = app_with_account(&dir, &server).await;
        for (late, code) in [(false, "shown"), (true, "in flight")] {
            app.servers[0].account.lock_key_pair();
            app.refresh_servers();
            assert!(!app.any_unlocked());
            let (pane, _) = RecoveryPane::open(
                app.registry.clone().unwrap(),
                app.servers[0].account.clone(),
                KeyStore::Off,
                recovery::Section::LostKeys,
            );
            app.show(Pane::Recovery(pane));
            let finish = app.pane_result();
            let asked = finish(Message::Recovery(RecoveryMessage::Asked(
                recovery::Asked::Code(recovery::Secret::for_test(code)),
            )));
            if late {
                let _ = app.handle(Message::LockAll);
                let _ = app.handle(asked);
            } else {
                let _ = app.handle(asked);
                assert!(app.any_unlocked());
                idle_tick(&mut app);
            }
            assert!(matches!(app.pane, Pane::Empty));
            assert!(app.visible_code().is_none());
            assert_eq!(app.handle(Message::CopyRecoveryKey).units(), 0);
            unlock_account(&mut app).await;
            assert_eq!(app.visible_code(), Some(code));
            let _ = app.handle(Message::RecoveryKeySaved);
            assert!(app.pending_codes.is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_unlock_resumes_the_account_key_and_each_backup_separately() {
        let server = halo_server_testserver::TestHaloServer::start(0)
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut app, account_code) = app_with_account(&dir, &server).await;
        let account = app.servers[0].account.clone();
        let entry = blocking(move || account.create_vault("Shared".into()))
            .await
            .unwrap();
        app.reload_vaults();
        let account_result = app.pane_result();
        let _ = app.handle(Message::OpenVault(entry.id.clone()));
        let vault_result = app.pane_result();
        let _ = app.handle(vault_result(vault_code("first", Some("one.halobackup"))));
        let _ = app.handle(Message::LockAll);
        let _ = app.handle(vault_result(vault_code("second", Some("two.halobackup"))));
        let _ = app.handle(account_result(Message::Server(
            ServerMessage::RecoveryKeyMade(Ok(account_code.clone())),
        )));
        assert_eq!(app.pending_codes.len(), 3);
        assert!(app.visible_code().is_none());
        unlock_account(&mut app).await;
        assert_eq!(app.visible_code(), Some(account_code.as_str()));
        let _ = app.handle(Message::RecoveryKeySaved);
        for _ in 0..2 {
            let Screen::RecoveryKey(KeyOwner::Backup { vault, path }) = &app.screen else {
                panic!("expected a backup key");
            };
            assert_eq!(vault, &entry.id);
            let expected = match path.as_str() {
                "one.halobackup" => "first",
                "two.halobackup" => "second",
                _ => panic!("wrong backup"),
            };
            assert_eq!(app.visible_code(), Some(expected));
            let _ = app.handle(Message::RecoveryKeySaved);
        }
        assert!(app.pending_codes.is_empty());
        assert!(matches!(app.screen, Screen::Main));
    }

    #[test]
    fn a_created_vault_reopens_locked_and_unlocks_with_its_passphrase_or_recovery_key() {
        let dir = tempfile::tempdir().unwrap();
        let events = Events::default();
        let Loaded {
            registry, opened, ..
        } = open_all(dir.path(), KeyStore::Off, &events).unwrap();
        assert!(opened.is_empty());

        let created =
            create_vault(&registry, KeyStore::Off, "Home".into(), PASSPHRASE.into()).unwrap();
        assert_eq!(created.core.state(), VaultState::Unlocked);
        assert_eq!(created.core.vault_name().unwrap().as_deref(), Some("Home"));
        // Not remembering keys isn't a failure to save one.
        assert!(created.key_error.is_none());
        let folder = created
            .core
            .create_folder(None, "Lab".into(), Position::End)
            .unwrap();
        created
            .core
            .create_host(
                Some(folder),
                "nas".into(),
                "10.0.0.2".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        drop((registry, created.core));

        // A fresh start: registered, locked, no saved key to try.
        let Loaded { opened, .. } = open_all(dir.path(), KeyStore::Off, &events).unwrap();
        assert_eq!(opened.len(), 1);
        let core = opened[0].core.clone().unwrap();
        let id = opened[0].entry.id.clone();
        assert_eq!(opened[0].entry.name, "Home");
        assert_eq!(core.state(), VaultState::Locked);

        let wrong = unlock(&core, KeyStore::Off, &id, "nope".into(), false);
        assert!(wrong.is_err());
        assert_eq!(core.state(), VaultState::Locked);

        unlock(&core, KeyStore::Off, &id, PASSPHRASE.into(), false).unwrap();
        let mut vault = Vault::new(opened[0].entry.clone(), Some(core.clone()), None);
        let top = &vault.rows[&None];
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].name, "Lab");
        // Expanding the folder loads its children on the next reload.
        let top_id = top[0].id.clone();
        vault.expanded.insert(top_id.clone());
        vault.reload().unwrap();
        let lab = Some(vault.rows[&None][0].id.clone());
        assert_eq!(vault.rows[&lab][0].name, "nas");

        core.lock();
        vault.reload().unwrap();
        // Locked, nothing shows; the open folder stays open for the next unlock.
        assert!(vault.rows.is_empty() && vault.expanded.contains(&top_id));

        unlock(&core, KeyStore::Off, &id, created.code, true).unwrap();
        assert_eq!(core.state(), VaultState::Unlocked);
    }
}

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
    button, checkbox, column, container, pick_list, row, rule, scrollable, space, text, text_input,
};
use iced::{Element, Fill, Font, Subscription, Task};
use zeroize::Zeroize;

use crate::credentials::{self, CredentialsMessage, CredentialsPane};
use crate::display::DisplaySettings;
use crate::guests::{self, GuestMessage, GuestPicker, Outcome};
use crate::inspector::{self, Inspector, InspectorMessage};
use crate::keys::KeyStore;
use crate::library::{self, MoveMessage, MovePane, TrashMessage, TrashPane};
use crate::members::{self, MembersMessage, MembersPane};
use crate::recovery::{self, RecoveryMessage, RecoveryPane};
use crate::restore::{self, SavedTab};
use crate::server::{self, Events, Server, ServerMessage, ServerPane};
use crate::settings::Settings;
use crate::shortcuts::Shortcut;
use crate::tabs::{self, Tab, TabMessage};
use crate::vault::{self, VaultMessage, VaultPane};
use crate::worker::blocking;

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
    pane: Pane,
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
        let Some(core) = self.unlocked_core().cloned() else {
            self.expanded.clear();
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

enum Screen {
    Loading,
    /// The root folder couldn't be opened.
    Fatal(String),
    Create(CreateForm),
    RecoveryKey {
        code: String,
    },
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
    Inspector(Inspector),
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
    fn vault(&self) -> Option<&str> {
        match self {
            Pane::Empty | Pane::Settings => None,
            Pane::Unlock { vault, .. }
            | Pane::Node { vault, .. }
            | Pane::NewFolder { vault, .. }
            | Pane::NewHost { vault, .. } => Some(vault),
            Pane::Guests(picker) => Some(&picker.vault),
            Pane::Inspector(p) => Some(&p.vault),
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
    /// A shared server vault's Members page.
    OpenMembers(String),
    Members(MembersMessage),
    Recovery(RecoveryMessage),
    /// An approved recovery was adopted: a notice, if any.
    RecoveryAdopted(Result<Option<String>, String>),
    /// Members of a vault (its entry id) whose keys an admin reset, waiting
    /// for a Manager to re-add or remove them.
    PendingRecovers(String, usize),
    /// Nothing to do (a background check found nothing).
    Ignore,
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
    pub fn new(root: PathBuf) -> (Self, Task<Message>) {
        let settings = Settings::load(&root);
        let keyring_available = KeyStore::available();
        let app = Self {
            root: root.clone(),
            settings,
            keyring_available,
            registry: None,
            vaults: Vec::new(),
            screen: Screen::Loading,
            pane: Pane::Empty,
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
        };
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
        (app, Task::batch([load, scale, monitor]))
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
        let any_unlocked = self.vaults.iter().any(|v| v.state == VaultState::Unlocked);
        let ticks = (self.settings.auto_lock_minutes > 0 && any_unlocked)
            .then(|| Subscription::run(ticks).map(|()| Message::Tick));
        let core_events =
            Subscription::run_with(self.events.clone(), Events::stream).map(Message::Core);
        // Shortcuts only reach here when no widget used the key.
        let shortcuts = iced::event::listen_with(|event, status, _| match (event, status) {
            (
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }),
                iced::event::Status::Ignored,
            ) => crate::shortcuts::shortcut(&key, modifiers).map(Message::Shortcut),
            _ => None,
        });
        let network = Subscription::run(network).map(Message::Network);
        Subscription::batch(
            [sessions, window, activity, core_events, shortcuts, network]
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
            E::RecoveryRequests { account, count } => {
                if let Some(s) = self.servers.iter_mut().find(|s| s.id() == account) {
                    s.recovery_requests = count;
                }
            }
            E::RecoveryHolders { account, count } => {
                if let Some(s) = self.servers.iter_mut().find(|s| s.id() == account) {
                    s.recovery_holders = count;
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
            E::RecoveryProgress { .. } => {}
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
        let (server, keys) = (server.account.clone(), self.keys());
        Task::perform(
            blocking(move || recovery::adopt_approved(&registry, &server, keys)),
            Message::RecoveryAdopted,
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

    /// Shows the Library with this pane.
    fn show(&mut self, pane: Pane) {
        self.pane = pane;
        self.active = None;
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
            self.pane = Pane::Empty;
        }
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

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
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
                self.screen = if self.vaults.is_empty() {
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
                    self.pane = Pane::Unlock {
                        vault: first_locked.entry.id.clone(),
                        secret: String::new(),
                        recovery: false,
                    };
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
                        self.vaults
                            .push(Vault::new(created.entry, Some(created.core), None));
                        self.show(Pane::Empty);
                        self.screen = Screen::RecoveryKey { code: created.code };
                    }
                    Err(e) => self.notice = Some(e),
                }
            }
            Message::CopyRecoveryKey => {
                if let Screen::RecoveryKey { code } = &self.screen {
                    return iced::clipboard::write(code.clone());
                }
            }
            Message::RecoveryKeySaved => self.screen = Screen::Main,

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
                let row = self
                    .vault(&vault)
                    .and_then(|v| v.rows.values().flatten().find(|r| r.id == id))
                    .cloned();
                let core = self.vault(&vault).and_then(|v| v.unlocked_core().cloned());
                if let (Some(row), Some(core)) = (row, core) {
                    let endpoints = endpoint_info(&core, &row);
                    self.show(Pane::Node {
                        vault,
                        row,
                        endpoints,
                    });
                }
            }
            Message::EditNode { vault, id } => {
                if let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) {
                    self.show(Pane::Inspector(Inspector::open(vault, id, core)));
                }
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
                let Pane::Inspector(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                let (vault, node) = (pane.vault.clone(), pane.node.clone());
                match outcome {
                    inspector::Outcome::Stay => {}
                    inspector::Outcome::Changed => self.refresh_keeping_pane(&vault),
                    inspector::Outcome::ChooseGuest { host, endpoint } => {
                        return self.update(Message::ChooseGuest {
                            vault,
                            host,
                            endpoint,
                        });
                    }
                    inspector::Outcome::Close => {
                        return self.update(Message::SelectNode { vault, id: node });
                    }
                }
                return task.map(Message::Inspector);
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
                let (task, outcome) = pane.update(message);
                let vault = pane.vault.clone();
                match outcome {
                    library::Outcome::Changed => self.refresh_keeping_pane(&vault),
                    library::Outcome::Close => self.show(Pane::Empty),
                    library::Outcome::Stay | library::Outcome::Moved { .. } => {}
                }
                return task.map(Message::TrashPane);
            }
            Message::Move(message) => {
                let Pane::Move(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                let from = pane.vault.clone();
                match outcome {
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
                return task.map(Message::Move);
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
                        self.show(Pane::Empty);
                        if self.vaults.is_empty() {
                            self.screen = Screen::Create(CreateForm::new("Halo", false));
                        }
                    }
                    vault::Outcome::Close => self.show(Pane::Empty),
                }
                return task.map(Message::VaultPane);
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
                let any_unlocked = self.vaults.iter().any(|v| v.state == VaultState::Unlocked);
                if minutes > 0 && any_unlocked && idle >= u64::from(minutes) * 60 {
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
                    let ids: Vec<String> = self.vaults.iter().map(|v| v.entry.id.clone()).collect();
                    return Task::perform(
                        blocking(move || ids.iter().try_for_each(|id| KeyStore::delete(id))),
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
                        self.pane = Pane::Empty;
                        // A server vault's unlock opened the account's others too.
                        let ids: Vec<String> =
                            self.vaults.iter().map(|v| v.entry.id.clone()).collect();
                        for id in ids {
                            self.refresh(&id);
                        }
                        self.refresh_servers();
                        let _ = vault;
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
                return task.map(Message::Members);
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
                return task.map(Message::Members);
            }
            Message::Recovery(message) => {
                let Pane::Recovery(pane) = &mut self.pane else {
                    return Task::none();
                };
                let (task, outcome) = pane.update(message);
                match outcome {
                    recovery::Outcome::Stay => {}
                    recovery::Outcome::Close => self.show(Pane::Settings),
                    recovery::Outcome::Changed => {
                        self.refresh_servers();
                        self.reload_vaults();
                    }
                }
                return task.map(Message::Recovery);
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
            Message::RecoveryAdopted(result) => {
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
                return task.map(Message::Server);
            }
            Message::Server(message) => {
                let Pane::Server(pane) = &mut self.pane else {
                    return Task::none();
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
                    }
                    server::Outcome::SignedOut(account) => {
                        self.refresh_servers();
                        self.reload_vaults();
                        let host = self
                            .servers
                            .iter()
                            .find(|s| s.id() == account)
                            .map_or_else(String::new, |s| format!(" of {}", s.info.host));
                        self.notice = Some(format!("Signed out{host}. Its vaults are locked."));
                    }
                    server::Outcome::Removed(id) => {
                        self.servers.retain(|s| s.id() != id);
                        self.show(Pane::Settings);
                    }
                    server::Outcome::Close => self.show(Pane::Settings),
                    server::Outcome::OpenRecovery(account, section) => {
                        let (Some(registry), Some(server)) = (
                            self.registry.clone(),
                            self.servers.iter().find(|s| s.id() == account),
                        ) else {
                            return task.map(Message::Server);
                        };
                        let (pane, open) = RecoveryPane::open(
                            registry,
                            server.account.clone(),
                            self.keys(),
                            section,
                        );
                        self.show(Pane::Recovery(pane));
                        return Task::batch([
                            task.map(Message::Server),
                            open.map(Message::Recovery),
                        ]);
                    }
                }
                return task.map(Message::Server);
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
            Message::FormCancel => self.pane = Pane::Empty,
            Message::FormSubmit => return self.submit_form(),
            Message::Trash { vault, id } => {
                let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) else {
                    return Task::none();
                };
                match core.trash_nodes(vec![id]) {
                    Ok(()) => {
                        self.pane = Pane::Empty;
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
            Screen::Loading => centered(text("Opening your vaults…")),
            Screen::Fatal(e) => centered(
                column![
                    text("Halo couldn't open its data folder").size(22),
                    text(e.as_str()),
                    text(format!("Folder: {}", self.root.display())).size(13),
                ]
                .spacing(12),
            ),
            Screen::Create(form) => self.create_view(form),
            Screen::RecoveryKey { code } => recovery_view(code),
            Screen::Main if self.full_screen && self.active.is_some() => self.main_view(),
            Screen::Main => row![
                container(self.sidebar()).width(300).height(Fill),
                rule::vertical(1),
                column![self.tab_bar(), self.main_view()].width(Fill),
            ]
            .into(),
        };
        match &self.notice {
            None => body,
            Some(n) => column![
                container(
                    row![
                        text(n.as_str()).width(Fill),
                        button("Dismiss")
                            .style(button::text)
                            .on_press(Message::DismissNotice),
                    ]
                    .spacing(12)
                    .align_y(iced::Center),
                )
                .padding([8, 16])
                .style(container::bordered_box),
                body,
            ]
            .into(),
        }
    }

    fn tab_bar(&self) -> Element<'_, Message> {
        if self.tabs.is_empty() && self.waiting.is_empty() {
            return space().height(0).into();
        }
        let style = |selected: bool| {
            if selected {
                button::primary
            } else {
                button::text
            }
        };
        let mut bar = row![button("Library")
            .style(style(self.active.is_none()))
            .on_press(Message::SelectTab(None))]
        .spacing(4)
        .padding([4, 8])
        .align_y(iced::Center);
        for tab in &self.tabs {
            let selected = self.active == Some(tab.id);
            bar = bar.push(
                row![
                    button(text(tab.title().to_owned()).size(14))
                        .style(style(selected))
                        .on_press(Message::SelectTab(Some(tab.id))),
                    button(text("×").size(14))
                        .style(button::text)
                        .padding([4, 6])
                        .on_press(Message::CloseTab(tab.id)),
                ]
                .align_y(iced::Center),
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
                row![
                    button(text(name).size(14).style(text::secondary))
                        .style(button::text)
                        .on_press(Message::SelectWaiting(*id)),
                    button(text("×").size(14))
                        .style(button::text)
                        .padding([4, 6])
                        .on_press(Message::CloseWaiting(*id)),
                ]
                .align_y(iced::Center),
            );
        }
        column![
            scrollable(bar).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(4).scroller_width(4)
            )),
            rule::horizontal(1)
        ]
        .into()
    }

    fn main_view(&self) -> Element<'_, Message> {
        match self.active.and_then(|id| self.tab(id)) {
            Some(tab) => {
                let id = tab.id;
                tab.view(self.full_screen).map(move |m| Message::Tab(id, m))
            }
            None => container(self.pane_view())
                .padding(24)
                .width(Fill)
                .height(Fill)
                .into(),
        }
    }

    fn create_view<'a>(&'a self, form: &'a CreateForm) -> Element<'a, Message> {
        let ready = !self.busy && !form.passphrase.is_empty() && !form.name.trim().is_empty();
        let submit = ready.then_some(Message::CreateSubmit);
        let mut buttons = row![].spacing(12);
        if form.cancellable {
            buttons = buttons.push(
                button("Cancel")
                    .style(button::secondary)
                    .on_press(Message::CreateCancel),
            );
        }
        buttons = buttons.push(
            button(if self.busy {
                "Creating…"
            } else {
                "Create Vault"
            })
            .on_press_maybe(submit.clone()),
        );
        centered(
            column![
                text(if form.cancellable {
                    "New Vault"
                } else {
                    "Welcome to Halo"
                })
                .size(28),
                text(
                    "Halo keeps your computers and their credentials in an encrypted vault. \
                     Choose a passphrase to protect it."
                ),
                text_input("Vault name", &form.name).on_input(Message::CreateName),
                text_input("Passphrase", &form.passphrase)
                    .secure(true)
                    .on_input(Message::CreatePassphrase),
                text_input("Confirm passphrase", &form.confirm)
                    .secure(true)
                    .on_input(Message::CreateConfirm)
                    .on_submit_maybe(submit),
                buttons,
            ]
            .spacing(14)
            .max_width(440),
        )
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let mut list = column![].spacing(2).padding(8);
        if self.search.trim().is_empty() {
            for vault in &self.vaults {
                list = list.push(self.vault_header(vault));
                if vault.state != VaultState::Unlocked || vault.collapsed {
                    continue;
                }
                let id = &vault.entry.id;
                for f in &vault.favorites {
                    list = list.push(self.node_button(id, f, format!("★ {}", f.name), 1));
                }
                list = self.push_children(list, vault, None, 1);
                if vault.rows.get(&None).is_none_or(Vec::is_empty) {
                    list = list.push(container(text("No computers yet").size(13)).padding([4, 28]));
                }
                let trash = match vault.trash_count {
                    0 => "Trash".to_owned(),
                    n => format!("Trash ({n})"),
                };
                let mut links = row![
                    space().width(22),
                    button(text("Credentials").size(12))
                        .style(button::text)
                        .on_press(Message::OpenCredentials(id.clone())),
                    button(text(trash).size(12))
                        .style(button::text)
                        .on_press(Message::OpenTrash(id.clone())),
                ]
                .spacing(4);
                if vault.is_server() {
                    links = links.push(
                        button(text("Members").size(12))
                            .style(button::text)
                            .on_press(Message::OpenMembers(id.clone())),
                    );
                }
                list = list.push(links);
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
                list = list.push(
                    button(column![
                        text(hit.row.name.as_str()).size(14),
                        text(path).size(11)
                    ])
                    .style(button::text)
                    .width(Fill)
                    .on_press(Message::SelectNode {
                        vault: vault.clone(),
                        id: hit.row.id.clone(),
                    }),
                );
            }
            if self.hits.is_empty() {
                list = list.push(container(text("Nothing matches.").size(13)).padding([4, 8]));
            }
        }
        let any_unlocked = self.vaults.iter().any(|v| v.state == VaultState::Unlocked);
        column![
            container(text_input("Search", &self.search).on_input(Message::Search)).padding([8, 8]),
            scrollable(list).height(Fill),
            rule::horizontal(1),
            row![
                button("New Vault")
                    .style(button::text)
                    .on_press(Message::NewVault),
                button("Settings")
                    .style(button::text)
                    .on_press(Message::OpenSettings),
                space::horizontal(),
                button("Lock")
                    .style(button::text)
                    .on_press_maybe(any_unlocked.then_some(Message::LockAll)),
            ]
            .padding(8),
        ]
        .into()
    }

    /// A row in the sidebar that selects `row`.
    fn node_button<'a>(
        &'a self,
        vault: &str,
        row: &NodeRow,
        label: String,
        depth: u16,
    ) -> Element<'a, Message> {
        let selected = self.active.is_none()
            && matches!(&self.pane, Pane::Node { row: r, .. } if r.id == row.id);
        row![
            space().width(f32::from(depth) * 14.0 + 21.0),
            button(text(label).size(14))
                .style(if selected {
                    button::primary
                } else {
                    button::text
                })
                .width(Fill)
                .padding([3, 6])
                .on_press(Message::SelectNode {
                    vault: vault.to_owned(),
                    id: row.id.clone(),
                }),
        ]
        .align_y(iced::Center)
        .into()
    }

    fn vault_header<'a>(&'a self, vault: &'a Vault) -> Element<'a, Message> {
        let status: String = match (vault.state, &vault.error) {
            (_, Some(_)) => "can't open".into(),
            (VaultState::Unlocked, _) if vault.is_server() => self.sync_label(vault),
            (VaultState::Unlocked, _) => String::new(),
            (VaultState::Locked, _) => "locked".into(),
            (VaultState::NoVault, _) => "not set up".into(),
            (VaultState::Failed, _) => "failed".into(),
        };
        let id = vault.entry.id.clone();
        let selected = self.active.is_none()
            && match &self.pane {
                Pane::Unlock { vault: v, .. } => *v == id,
                Pane::Vault(p) => p.vault == id,
                _ => false,
            };
        let unlocked = vault.state == VaultState::Unlocked;
        let toggle: Element<'a, Message> = if unlocked {
            button(text(if vault.collapsed { "▸" } else { "▾" }).size(13))
                .style(button::text)
                .padding([2, 4])
                .on_press(Message::ToggleVault(id.clone()))
                .into()
        } else {
            space().width(21).into()
        };
        // An unlocked vault's name opens its page; a locked one's, the unlock form.
        let open = if unlocked {
            Message::OpenVault(id.clone())
        } else {
            Message::VaultClicked(id.clone())
        };
        let mut header = row![
            toggle,
            button(
                row![
                    text(vault.entry.name.as_str()).font(Font {
                        weight: iced::font::Weight::Bold,
                        ..Font::DEFAULT
                    }),
                    text(status).size(12),
                ]
                .spacing(8)
                .align_y(iced::Center),
            )
            .style(if selected {
                button::primary
            } else {
                button::text
            })
            .width(Fill)
            .on_press(open),
        ]
        .align_y(iced::Center);
        if unlocked && vault.can_edit() {
            header = header
                .push(
                    button(text("+ Folder").size(12))
                        .style(button::text)
                        .on_press(Message::NewFolder(id.clone())),
                )
                .push(
                    button(text("+ Computer").size(12))
                        .style(button::text)
                        .on_press(Message::NewHost(id)),
                );
        }
        header.into()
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
            let toggle: Element<'a, Message> = if r.kind == NodeKindTag::Folder && r.has_children {
                button(text(if expanded { "▾" } else { "▸" }).size(13))
                    .style(button::text)
                    .padding([2, 4])
                    .on_press(Message::ToggleFolder {
                        vault: vault.entry.id.clone(),
                        id: r.id.clone(),
                    })
                    .into()
            } else {
                space().width(21).into()
            };
            let selected = self.active.is_none()
                && matches!(&self.pane, Pane::Node { row, .. } if row.id == r.id);
            let label = match r.kind {
                NodeKindTag::Folder => format!("📁 {}", r.name),
                NodeKindTag::Host => r.name.clone(),
            };
            list = list.push(
                row![
                    space().width(f32::from(depth) * 14.0),
                    toggle,
                    button(text(label).size(14))
                        .style(if selected {
                            button::primary
                        } else {
                            button::text
                        })
                        .width(Fill)
                        .padding([3, 6])
                        .on_press(Message::SelectNode {
                            vault: vault.entry.id.clone(),
                            id: r.id.clone(),
                        }),
                ]
                .align_y(iced::Center),
            );
            if expanded {
                list = self.push_children(list, vault, Some(r.id.clone()), depth + 1);
            }
        }
        list
    }

    fn pane_view(&self) -> Element<'_, Message> {
        match &self.pane {
            Pane::Empty => centered(text(
                if self.vaults.iter().any(|v| v.state == VaultState::Unlocked) {
                    "Select a computer, or add one with + Computer."
                } else {
                    "Select a vault to unlock it."
                },
            )),
            Pane::Settings => self.settings_view(),
            Pane::Unlock {
                vault,
                secret,
                recovery,
            } => {
                let name = self.vault(vault).map_or("", |v| v.entry.name.as_str());
                let submit = (!self.busy && !secret.is_empty()).then_some(Message::UnlockSubmit);
                let mut form = column![
                    text(format!("Unlock {name}")).size(24),
                    text_input(
                        if *recovery {
                            "Recovery Key"
                        } else {
                            "Passphrase"
                        },
                        secret
                    )
                    .secure(!*recovery)
                    .on_input(Message::UnlockSecret)
                    .on_submit_maybe(submit.clone()),
                    checkbox(*recovery)
                        .label("Use my Recovery Key instead")
                        .on_toggle(Message::UnlockUseRecovery),
                    button(if self.busy { "Unlocking…" } else { "Unlock" }).on_press_maybe(submit),
                ]
                .spacing(14)
                .max_width(400);
                if self.keyring_available && !self.settings.remember_keys {
                    form = form.push(
                        text(
                            "To skip this step at launch, turn on Remember Vault Keys in \
                             Settings.",
                        )
                        .size(13),
                    );
                }
                centered(form)
            }
            Pane::Node {
                vault,
                row,
                endpoints,
            } => node_view(
                vault,
                row,
                endpoints,
                self.vault(vault).is_none_or(Vault::can_edit),
            ),
            Pane::Guests(picker) => picker.view().map(Message::Guests),
            Pane::Inspector(p) => p.view().map(Message::Inspector),
            Pane::Credentials(p) => p.view().map(Message::Credentials),
            Pane::Trash(p) => p.view().map(Message::TrashPane),
            Pane::Move(p) => p.view().map(Message::Move),
            Pane::Vault(p) => p.view().map(Message::VaultPane),
            Pane::Server(p) => p.view().map(Message::Server),
            Pane::Members(p) => p.view().map(Message::Members),
            Pane::Recovery(p) => p.view().map(Message::Recovery),
            Pane::NewFolder { name, .. } => form(
                "New Folder",
                column![text_input("Name", name)
                    .on_input(Message::FormName)
                    .on_submit(Message::FormSubmit)],
            ),
            Pane::NewHost {
                name,
                address,
                protocols,
                port,
                ..
            } => {
                let mut checks = column![text("Connect with").size(13)].spacing(6);
                for p in PROTOCOLS {
                    checks = checks.push(
                        checkbox(protocols.contains(&p))
                            .label(protocol_name(p))
                            .on_toggle(move |on| Message::FormProtocol(p, on)),
                    );
                }
                form(
                    "New Computer",
                    column![
                        text_input("Name", name).on_input(Message::FormName),
                        text_input("Address (host name or IP)", address)
                            .on_input(Message::FormAddress)
                            .on_submit(Message::FormSubmit),
                        text_input("Port (optional; each connection's default if empty)", port)
                            .on_input(Message::FormPort)
                            .on_submit(Message::FormSubmit),
                        checks,
                    ]
                    .spacing(12),
                )
            }
        }
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let mut remember = checkbox(self.settings.remember_keys).label("Remember vault keys");
        if self.keyring_available {
            remember = remember.on_toggle(Message::RememberKeys);
        }
        let mut c = column![
            text("Settings").size(26),
            remember,
            text(
                "Keeps each vault's key in the system keyring, so vaults unlock by \
                 themselves when Halo starts. The keyring opens when you log in and doesn't \
                 ask again, so anyone using your account could open your vaults. When this \
                 is off, Halo asks for your passphrase each time and keeps no keys."
            )
            .size(13),
        ]
        .spacing(12)
        .max_width(560);
        c = c
            .push(rule::horizontal(1))
            .push(text("Halo Servers").size(18));
        if self.servers.is_empty() {
            c = c.push(
                text(
                    "A Halo server syncs vaults between your devices, encrypted with your Halo \
                     passphrase.",
                )
                .size(13),
            );
        }
        for s in &self.servers {
            let label = server::status_label(&s.status);
            c = c.push(
                row![
                    column![
                        text(format!("{} on {}", s.info.username, s.info.host)),
                        text(if label.is_empty() {
                            "in sync".to_owned()
                        } else {
                            label
                        })
                        .size(12),
                    ]
                    .width(Fill),
                    button(text("Open").size(13))
                        .style(button::secondary)
                        .on_press(Message::OpenServer(s.id().to_owned())),
                ]
                .align_y(iced::Center),
            );
        }
        c = c.push(
            button(text("Sign In to a Server…").size(14))
                .style(button::secondary)
                .on_press(Message::SignInServer),
        );
        let minutes = self.settings.auto_lock_minutes;
        let choices = [0, 1, 5, 15, 30, 60].map(AutoLockChoice);
        c = c.push(rule::horizontal(1)).push(
            row![
                text("Lock vaults after").width(Fill),
                pick_list(choices, Some(AutoLockChoice(minutes)), |m| {
                    Message::AutoLock(m.0)
                }),
            ]
            .spacing(12)
            .align_y(iced::Center),
        );
        c = c.push(
            text(
                "Counted from the last key press, click or scroll in Halo. Open \
                 connections keep running while their vault is locked.",
            )
            .size(13),
        );
        if !self.keyring_available {
            c = c.push(text("The keyring is turned off (HALO_NO_KEYRING is set).").size(13));
        } else if self.settings.remember_keys {
            c = c.push(
                text(
                    "Already-unlocked vaults are remembered the next time you unlock them \
                     with your passphrase.",
                )
                .size(13),
            );
        }
        c.into()
    }
}

fn centered<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content).center(Fill).padding(24).into()
}

fn form<'a>(title: &'a str, fields: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    column![
        text(title).size(24),
        fields,
        row![
            button("Cancel")
                .style(button::secondary)
                .on_press(Message::FormCancel),
            button("Add").on_press(Message::FormSubmit),
        ]
        .spacing(12),
    ]
    .spacing(16)
    .max_width(440)
    .into()
}

fn recovery_view(code: &str) -> Element<'_, Message> {
    centered(
        column![
            text("Your Recovery Key").size(28),
            text(
                "If you forget your passphrase, this key is the only way back into your \
                 vault. Halo doesn't keep a copy: write it down or save it in a password \
                 manager now. It won't be shown again."
            ),
            container(text(code).font(Font::MONOSPACE).size(18))
                .padding(16)
                .style(container::bordered_box),
            row![
                button("Copy")
                    .style(button::secondary)
                    .on_press(Message::CopyRecoveryKey),
                button("I've Saved My Recovery Key").on_press(Message::RecoveryKeySaved),
            ]
            .spacing(12),
        ]
        .spacing(16)
        .max_width(520),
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

/// `can_edit`: false for a shared vault's Viewer, who sees details only.
fn node_view<'a>(
    vault: &'a str,
    row: &'a NodeRow,
    info: &'a HashMap<String, EndpointInfo>,
    can_edit: bool,
) -> Element<'a, Message> {
    let mut details = column![text(row.name.as_str()).size(26)].spacing(10);
    match row.kind {
        NodeKindTag::Folder => details = details.push(text("Folder").size(13)),
        NodeKindTag::Host => {
            details = details.push(text(row.address.as_deref().unwrap_or("No address")));
            let mut endpoints = column![text("Connections").size(13)].spacing(6);
            for e in &row.endpoints {
                let extra = info.get(&e.id).cloned().unwrap_or_default();
                let mut line = protocol_name(e.protocol).to_owned();
                if let Some(label) = &e.label {
                    line = format!("{line} — {label}");
                }
                if let Some(port) = extra.port {
                    line = format!("{line}, port {port}");
                }
                if e.is_default {
                    line.push_str("  (default)");
                }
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
                let mut line_row = row![text(line).width(Fill)]
                    .spacing(8)
                    .align_y(iced::Center);
                if proxmox {
                    line_row = line_row.push(
                        button(text("Choose Guest…").size(13))
                            .style(button::text)
                            .on_press(Message::ChooseGuest {
                                vault: vault.to_owned(),
                                host: row.id.clone(),
                                endpoint: e.id.clone(),
                            }),
                    );
                }
                line_row = line_row.push(
                    button(text("Connect").size(13))
                        .style(button::secondary)
                        .on_press_maybe(connect),
                );
                endpoints = endpoints.push(line_row);
                if proxmox {
                    let guest = extra
                        .guest
                        .as_ref()
                        .map_or_else(|| "No guest chosen".to_owned(), guests::label);
                    endpoints = endpoints.push(text(format!("Guest: {guest}")).size(13));
                }
            }
            if row.endpoints.is_empty() {
                endpoints = endpoints.push(text("None yet"));
            }
            details = details.push(endpoints);
        }
    }
    let (vault_id, id) = (vault.to_owned(), row.id.clone());
    let mut actions = row![
        button(if can_edit { "Edit…" } else { "Details…" }).on_press(Message::EditNode {
            vault: vault_id.clone(),
            id: id.clone(),
        }),
        button(if row.favorite {
            "★ Favorite"
        } else {
            "☆ Favorite"
        })
        .style(button::secondary)
        .on_press(Message::Favorite {
            vault: vault_id.clone(),
            id: id.clone(),
            on: !row.favorite,
        }),
    ]
    .spacing(8);
    if can_edit {
        actions = actions
            .push(
                button("Move…")
                    .style(button::secondary)
                    .on_press(Message::MoveNode {
                        vault: vault_id.clone(),
                        id: id.clone(),
                    }),
            )
            .push(
                button("Move to Trash")
                    .style(button::danger)
                    .on_press(Message::Trash {
                        vault: vault_id,
                        id,
                    }),
            );
    }
    details = details
        .push(space().height(12))
        .push(actions.wrap().vertical_spacing(8));
    scrollable(details.max_width(560)).into()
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
    mut passphrase: String,
) -> Result<Created, String> {
    let entry = registry.create_local(name).map_err(|e| e.to_string())?;
    let core = match registry.core(entry.id.clone()) {
        Ok(core) => core,
        Err(e) => {
            let _ = registry.remove(entry.id.clone(), true);
            return Err(e.to_string());
        }
    };
    let result = core.create_vault(passphrase.clone());
    passphrase.zeroize();
    match result {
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
    mut secret: String,
    recovery: bool,
) -> Result<Option<String>, String> {
    let result = if recovery {
        core.unlock_with_recovery(secret.clone())
    } else {
        core.unlock_with_passphrase(secret.clone())
    };
    secret.zeroize();
    let mut handoff = result.map_err(|e| e.to_string())?;
    let _ = core.snapshot_if_due();
    let saved = keys.save(vault_id, &handoff.bytes);
    handoff.zeroize();
    Ok(saved.err())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSPHRASE: &str = "correct horse battery staple 42";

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
        vault.expanded.insert(top[0].id.clone());
        vault.reload().unwrap();
        let lab = Some(vault.rows[&None][0].id.clone());
        assert_eq!(vault.rows[&lab][0].name, "nas");

        core.lock();
        vault.reload().unwrap();
        assert!(vault.rows.is_empty() && vault.expanded.is_empty());

        unlock(&core, KeyStore::Off, &id, created.code, true).unwrap();
        assert_eq!(core.state(), VaultState::Unlocked);
    }
}

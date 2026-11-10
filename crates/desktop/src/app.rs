//! The window: Welcome (first vault), the Recovery Key, and the main view with the
//! vault sidebar, a Library pane and one tab per open connection.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use halo_ffi::{
    FieldInput, FieldValue, HaloCore, NodeKindTag, NodeRow, Position, ProtocolTag,
    ProxmoxGuestRecord, Target, VaultEntry, VaultKind, VaultRegistry, VaultState,
};
use iced::widget::{
    button, checkbox, column, container, row, rule, scrollable, space, text, text_input,
};
use iced::{Element, Fill, Font, Subscription, Task};
use zeroize::Zeroize;

use crate::guests::{self, GuestMessage, GuestPicker, Outcome};
use crate::keys::KeyStore;
use crate::settings::Settings;
use crate::tabs::{self, Tab, TabMessage};
use crate::worker::blocking;

const PROTOCOLS: [ProtocolTag; 6] = [
    ProtocolTag::Ssh,
    ProtocolTag::Rdp,
    ProtocolTag::Vnc,
    ProtocolTag::ScreenSharing,
    ProtocolTag::Proxmox,
    ProtocolTag::PiKvm,
];

fn protocol_name(p: ProtocolTag) -> &'static str {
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
        };
        if let Err(e) = vault.reload() {
            vault.error = Some(e);
        }
        vault
    }

    fn is_server(&self) -> bool {
        matches!(self.entry.kind, VaultKind::Server { .. })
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
        let Some(core) = self.unlocked_core().cloned() else {
            self.expanded.clear();
            return Ok(());
        };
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
    Loaded(Result<(Arc<VaultRegistry>, Vec<Opened>), String>),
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
        endpoint: String,
        host_name: String,
        protocol: ProtocolTag,
    },
    WindowSize(iced::Size),
    Scale(f32),
    /// Open the guest picker for a Proxmox connection.
    ChooseGuest {
        vault: String,
        host: String,
        endpoint: String,
    },
    Guests(GuestMessage),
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
        };
        let keys = app.keys();
        let load = Task::perform(blocking(move || open_all(&root, keys)), Message::Loaded);
        let scale = iced::window::latest()
            .and_then(iced::window::scale_factor)
            .map(Message::Scale);
        (app, Task::batch([load, scale]))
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
        Subscription::batch([sessions, window].into_iter().chain(frames))
    }

    /// What a new graphical session asks for: the area beside the sidebar
    /// and under the tab bar, and the keyboard layout.
    fn graphical_open(&self, protocol: ProtocolTag) -> halo_ffi::GraphicalOpen {
        let view = iced::Size::new(
            (self.window.width - 301.0).max(200.0),
            (self.window.height - 41.0).max(200.0),
        );
        let (width, height, scale_percent) = tabs::remote_size(protocol, view, self.scale);
        halo_ffi::GraphicalOpen {
            width,
            height,
            scale_percent,
            keyboard_layout: keyboard_layout(),
            phone: false,
        }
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
            Message::Loaded(Ok((registry, opened))) => {
                self.busy = false;
                self.registry = Some(registry);
                for o in opened {
                    if let Some(n) = o.notice {
                        self.notice = Some(format!("{}: {n}", o.entry.name));
                    }
                    let vault = match o.core {
                        Ok(core) => Vault::new(o.entry, Some(core), None),
                        Err(e) => Vault::new(o.entry, None, Some(e)),
                    };
                    self.vaults.push(vault);
                }
                self.screen = if self.vaults.is_empty() {
                    Screen::Create(CreateForm::new("Halo", false))
                } else {
                    Screen::Main
                };
                if let Some(first_locked) = self
                    .vaults
                    .iter()
                    .find(|v| v.state == VaultState::Locked && !v.is_server())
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
                    VaultState::Locked if !vault.is_server() => {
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
                        self.refresh(&vault);
                    }
                    Err(e) => self.notice = Some(e),
                }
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

            Message::WindowSize(size) => self.window = size,
            Message::Frame => {}
            Message::Scale(scale) => self.scale = scale,
            Message::Connect {
                vault,
                endpoint,
                host_name,
                protocol,
            } => {
                let Some(core) = self.vault(&vault).and_then(|v| v.unlocked_core().cloned()) else {
                    return Task::none();
                };
                let open = self.graphical_open(protocol);
                match Tab::open(self.next_tab, host_name, endpoint, protocol, core, open) {
                    Ok(tab) => {
                        self.active = Some(tab.id);
                        self.next_tab += 1;
                        self.tabs.push(tab);
                    }
                    Err(e) => self.notice = Some(e.to_string()),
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
                }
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
        if self.tabs.is_empty() {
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
                tab.view().map(move |m| Message::Tab(id, m))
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
        for vault in &self.vaults {
            list = list.push(self.vault_header(vault));
            if vault.state == VaultState::Unlocked && !vault.collapsed {
                list = self.push_children(list, vault, None, 1);
                if vault.rows.get(&None).is_none_or(Vec::is_empty) {
                    list = list.push(container(text("No computers yet").size(13)).padding([4, 28]));
                }
            }
        }
        let any_unlocked = self.vaults.iter().any(|v| v.state == VaultState::Unlocked);
        column![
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

    fn vault_header<'a>(&'a self, vault: &'a Vault) -> Element<'a, Message> {
        let status = match (vault.state, &vault.error) {
            (_, Some(_)) => "can't open",
            (VaultState::Unlocked, _) => "",
            (VaultState::Locked, _) if vault.is_server() => "server, not supported yet",
            (VaultState::Locked, _) => "locked",
            (VaultState::NoVault, _) => "not set up",
            (VaultState::Failed, _) => "failed",
        };
        let selected = self.active.is_none()
            && matches!(&self.pane, Pane::Unlock { vault: v, .. } if *v == vault.entry.id);
        let mut header = row![button(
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
        .on_press(Message::VaultClicked(vault.entry.id.clone())),]
        .align_y(iced::Center);
        if vault.state == VaultState::Unlocked {
            header = header
                .push(
                    button(text("+ Folder").size(12))
                        .style(button::text)
                        .on_press(Message::NewFolder(vault.entry.id.clone())),
                )
                .push(
                    button(text("+ Computer").size(12))
                        .style(button::text)
                        .on_press(Message::NewHost(vault.entry.id.clone())),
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
            } => node_view(vault, row, endpoints),
            Pane::Guests(picker) => picker.view().map(Message::Guests),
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

fn node_view<'a>(
    vault: &'a str,
    row: &'a NodeRow,
    info: &'a HashMap<String, EndpointInfo>,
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
    details = details.push(space().height(12)).push(
        button("Move to Trash")
            .style(button::danger)
            .on_press(Message::Trash {
                vault: vault.to_owned(),
                id: row.id.clone(),
            }),
    );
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

/// Opens the registry and every vault's core, unlocking each with its saved key.
fn open_all(
    root: &std::path::Path,
    keys: KeyStore,
) -> Result<(Arc<VaultRegistry>, Vec<Opened>), String> {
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
                            let _ = core.unlock_with_key(key.to_vec());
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
    Ok((registry, opened))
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
        let (registry, opened) = open_all(dir.path(), KeyStore::Off).unwrap();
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
        let (_registry, opened) = open_all(dir.path(), KeyStore::Off).unwrap();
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

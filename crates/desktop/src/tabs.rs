//! Connection tabs: one session each (SSH with a terminal, or RDP, VNC and
//! Screen Sharing with a remote screen), and the prompts it raises.

use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use halo_ffi::{
    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, GraphicalCapabilities,
    GraphicalOpen, GraphicalSession, HaloCore, HaloError, InputEvent, InsecureKind, KbdQuestion,
    NetworkKind, PowerActionRecord, PromptReason, ProtocolTag, SessionEvent, SessionState,
    SshSession, TrustKind,
};
use halo_framebuffer::Framebuffer;
use iced::futures::Stream;
use iced::widget::{button, checkbox, column, container, pick_list, row, shader, text, text_input};
use iced::{Element, Fill, Font, Size, Task};
use zeroize::Zeroize;

use crate::display::{self, DisplaySettings};
use crate::screen::{self, FrameWatch, RemoteCursor, Screen};
use crate::terminal::{self, Effect, Terminal, TerminalView};
use crate::worker::blocking;

/// `HALO_DEBUG_EVENTS` prints every session event and prompt answer to stderr.
/// They never carry secrets: passwords travel only in answers, which print
/// as accept or cancel.
fn debug_events() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HALO_DEBUG_EVENTS").is_some())
}

/// How long a window size has to hold before the remote desktop is resized.
const RESIZE_SETTLE: Duration = Duration::from_millis(300);

/// A question the session is waiting on.
pub enum Prompt {
    /// Trust an SSH host key?
    Trust {
        id: u64,
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        /// The fingerprint Halo trusted before, when the key changed.
        old: Option<String>,
    },
    /// Trust a TLS certificate (RDP)?
    Certificate {
        id: u64,
        host: String,
        port: u16,
        sha256: String,
        subject: String,
        issuer: String,
        trusted_by_system: bool,
        name_matches: bool,
        /// The certificate Halo trusted before, when it changed.
        old: Option<String>,
    },
    /// Connect without encryption or without a password (VNC)?
    Insecure {
        id: u64,
        host: String,
        port: u16,
        kind: InsecureKind,
    },
    /// Start a stopped Proxmox guest before connecting?
    StartGuest { id: u64, name: String },
    Credential {
        id: u64,
        title: String,
        /// `None`: no user name is asked for (a key passphrase, a VNC password).
        username: Option<String>,
        username_label: &'static str,
        secret_label: &'static str,
        secret: String,
        save: bool,
        can_save: bool,
        /// "Save for me" (a shared vault's member without every credential):
        /// `Some(on)` when offered.
        save_for_me: Option<bool>,
        /// An API token rather than a password.
        token: bool,
        rejected: bool,
        message: Option<String>,
    },
    Kbd {
        id: u64,
        name: String,
        instructions: String,
        questions: Vec<KbdQuestion>,
        answers: Vec<String>,
    },
}

impl Prompt {
    pub fn id(&self) -> u64 {
        match self {
            Self::Trust { id, .. }
            | Self::Certificate { id, .. }
            | Self::Insecure { id, .. }
            | Self::StartGuest { id, .. }
            | Self::Credential { id, .. }
            | Self::Kbd { id, .. } => *id,
        }
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        match self {
            Prompt::Credential { secret, .. } => secret.zeroize(),
            Prompt::Kbd { answers, .. } => answers.iter_mut().for_each(Zeroize::zeroize),
            _ => {}
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.forget_save_for_me();
    }
}

/// One open connection of either kind.
#[derive(Clone)]
pub enum Session {
    Ssh(Arc<SshSession>),
    Graphical(Arc<GraphicalSession>),
}

impl Session {
    async fn next_event(&self) -> SessionEvent {
        match self {
            Session::Ssh(s) => s.next_event().await,
            Session::Graphical(s) => s.next_event().await,
        }
    }

    fn answer_trust(&self, id: u64, trust: bool) {
        match self {
            Session::Ssh(s) => s.answer_trust(id, trust),
            Session::Graphical(s) => s.answer_trust(id, trust),
        }
    }

    fn answer_credential(&self, id: u64, answer: Option<CredentialAnswer>) {
        match self {
            Session::Ssh(s) => s.answer_credential(id, answer),
            Session::Graphical(s) => s.answer_credential(id, answer),
        }
    }

    fn reconnect(&self) {
        match self {
            Session::Ssh(s) => s.reconnect(),
            Session::Graphical(s) => s.reconnect(),
        }
    }

    fn close(&self) {
        match self {
            Session::Ssh(s) => s.close(),
            Session::Graphical(s) => s.close(),
        }
    }
}

/// What a tab shows.
enum Body {
    Terminal(Box<Terminal>),
    Screen(ScreenState),
}

struct ScreenState {
    fb: Arc<Framebuffer>,
    capabilities: GraphicalCapabilities,
    /// How the session was opened, for Reconnect.
    open: GraphicalOpen,
    /// Keys sent down and not yet up, released when the screen loses focus.
    pressed: BTreeSet<u32>,
    /// The widget's size and the window's scale, once laid out.
    view: Option<(Size, f32)>,
    /// Bumped on each resize, so only the last of a burst reaches the remote.
    resize_generation: u64,
    /// False while a KVM reports no video.
    video: bool,
    /// The remote pointer, once the session sends one.
    cursor: Option<Arc<RemoteCursor>>,
    cursor_serial: u64,
    /// Drawn one remote pixel per screen pixel, rather than fitted (Display menu).
    actual_size: bool,
    /// A power action waiting for the user to confirm it (Proxmox).
    confirm_power: Option<PowerActionRecord>,
    /// Clipboard text to type, and the characters it can't type (KVM).
    pending_type: Option<(String, Vec<String>)>,
}

/// Something the toolbar above a remote screen does.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolbarAction {
    /// Press these HID usages together, then let go.
    Keys(Vec<u32>),
    Power(PowerActionRecord),
    /// Fit to the tab (false) or show at actual size (true).
    Display(bool),
    SaveDisplay,
    TypeClipboard,
    FullScreen,
}

/// A toolbar menu entry.
#[derive(Debug, Clone, PartialEq)]
struct MenuItem {
    label: String,
    action: ToolbarAction,
}

impl std::fmt::Display for MenuItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Key combinations to send, for a Mac (Screen Sharing) or anything else.
fn key_items(mac: bool) -> Vec<MenuItem> {
    const CTRL: u32 = 0xE0;
    const ALT: u32 = 0xE2;
    const GUI: u32 = 0xE3;
    let combos: Vec<(&str, Vec<u32>)> = if mac {
        vec![
            ("⌘Q", vec![GUI, 0x14]),
            ("⌘Tab", vec![GUI, 0x2B]),
            ("⌃⌥Delete", vec![CTRL, ALT, 0x4C]),
            ("⌘Space", vec![GUI, 0x2C]),
        ]
    } else {
        vec![
            ("Ctrl+Alt+Del", vec![CTRL, ALT, 0x4C]),
            ("Windows key", vec![GUI]),
            ("Win+R", vec![GUI, 0x15]),
            ("Win+L", vec![GUI, 0x0F]),
            ("Alt+Tab", vec![ALT, 0x2B]),
            ("Alt+F4", vec![ALT, 0x3D]),
            ("Print Screen", vec![0x46]),
        ]
    };
    combos
        .into_iter()
        .map(|(label, keys)| MenuItem {
            label: label.into(),
            action: ToolbarAction::Keys(keys),
        })
        .chain((1..=12u32).map(|n| MenuItem {
            label: format!("F{n}"),
            action: ToolbarAction::Keys(vec![0x39 + n]),
        }))
        .collect()
}

fn power_label(action: PowerActionRecord) -> &'static str {
    match action {
        PowerActionRecord::Start => "Start",
        PowerActionRecord::Shutdown => "Shut Down",
        PowerActionRecord::Reboot => "Reboot",
        PowerActionRecord::Reset => "Reset",
        PowerActionRecord::Stop => "Stop",
    }
}

pub struct Tab {
    pub id: u64,
    /// The vault and computer it belongs to, for saving the open tabs.
    pub vault: String,
    pub host: String,
    pub host_name: String,
    protocol: ProtocolTag,
    settings: DisplaySettings,
    endpoint: String,
    core: Arc<HaloCore>,
    session: Session,
    /// Bumped for each new session (Reconnect after a close), so the event
    /// subscription restarts.
    generation: u64,
    body: Body,
    remote_title: Option<String>,
    state: SessionState,
    prompt: Option<Prompt>,
    closed: Option<String>,
    notice: Option<String>,
    /// A sign-in to keep with Save for me once the connection works (a
    /// rejected one is never kept): user name, secret, and whether it's a token.
    pending_save: Option<(String, String, bool)>,
}

/// What a tab message changes.
#[derive(Debug, Clone)]
pub enum TabMessage {
    Event {
        generation: u64,
        event: SessionEvent,
    },
    Terminal(terminal::Action),
    Screen(screen::Action),
    /// The local clipboard, read when the screen took focus.
    LocalClipboard(Option<String>),
    /// A resize burst ended; act on it if `generation` is still the latest.
    ResizeSettled(u64),
    Username(String),
    Secret(String),
    Save(bool),
    SaveForMe(bool),
    KbdAnswer(usize, String),
    /// Answer prompt `id`: accept or trust, or cancel. An answer to a prompt
    /// that's gone (a second click on its button) doesn't reach the next one.
    Answer(u64, bool),
    /// Retry now while reconnecting; open a new session once closed.
    Reconnect,
    /// Start the Proxmox guest (it's off).
    StartGuest,
    Toolbar(ToolbarAction),
    /// Clipboard text to type into a KVM.
    TypeText(Option<String>),
    /// Go ahead (true) or not with the power action or typing waiting to be confirmed.
    ConfirmPower(bool),
    ConfirmType(bool),
}

fn close_message(reason: &CloseReason, host: &str, certificates: bool) -> String {
    match reason {
        CloseReason::Network { kind } => match kind {
            NetworkKind::Dns => format!("Couldn't find {host}."),
            NetworkKind::Refused => format!("{host} refused the connection."),
            NetworkKind::Timeout | NetworkKind::Unreachable => format!("{host} didn't respond."),
            NetworkKind::Lost => format!("The connection to {host} was lost."),
        },
        CloseReason::AuthFailed { message: Some(m) } => format!("Sign-in to {host} failed: {m}"),
        CloseReason::AuthFailed { message: None } => format!("Sign-in to {host} failed."),
        CloseReason::TrustRejected if certificates => {
            "Not connected: the certificate wasn't trusted.".into()
        }
        CloseReason::HostKeyChanged if certificates => {
            "The certificate changed. Reconnect to check the new one.".into()
        }
        CloseReason::TrustRejected | CloseReason::HostKeyChanged => {
            "Not connected: the host key wasn't trusted.".into()
        }
        CloseReason::Unsupported { what } => {
            format!("{host} needs something Halo doesn't support yet: {what}")
        }
        CloseReason::RemoteClosed {
            message: Some(m), ..
        } => m.clone(),
        CloseReason::RemoteClosed {
            exit_status: Some(status),
            ..
        } if *status != 0 => format!("Session ended (exit status {status})."),
        CloseReason::RemoteClosed { .. } => "Session ended.".into(),
        CloseReason::UserClosed => "Not connected.".into(),
        CloseReason::Internal { .. } => "Something went wrong in Halo.".into(),
    }
}

/// The session's events, tagged with the tab and generation they belong to.
#[derive(Clone)]
pub struct Watch {
    tab: u64,
    generation: u64,
    session: Session,
}

impl Hash for Watch {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.tab, self.generation).hash(state);
    }
}

pub fn events(watch: &Watch) -> impl Stream<Item = (u64, TabMessage)> + use<> {
    let (tab, generation) = (watch.tab, watch.generation);
    iced::futures::stream::unfold(Some(watch.session.clone()), move |session| async move {
        let session = session?;
        let event = session.next_event().await;
        // `Closed` repeats forever; stop after the first.
        let next = (!matches!(event, SessionEvent::Closed { .. })).then_some(session);
        Some(((tab, TabMessage::Event { generation, event }), next))
    })
}

fn open_session(
    core: &Arc<HaloCore>,
    protocol: ProtocolTag,
    endpoint: &str,
    open: &GraphicalOpen,
    sound: bool,
) -> Result<Session, HaloError> {
    Ok(match protocol {
        // 0×0: the terminal hasn't been laid out; it reports its size once it is.
        ProtocolTag::Ssh => Session::Ssh(core.clone().open_ssh(endpoint.to_owned(), 0, 0)?),
        _ => {
            let session = core
                .clone()
                .open_graphical(endpoint.to_owned(), open.clone())?;
            // Only RDP has sound; for it, `next_audio` ends with the session.
            if protocol == ProtocolTag::Rdp && sound {
                crate::audio::play(session.clone());
            }
            Session::Graphical(session)
        }
    })
}

impl Tab {
    /// Opens a connection. `open` sizes a graphical session (SSH ignores it).
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        id: u64,
        vault: String,
        host: String,
        host_name: String,
        endpoint: String,
        protocol: ProtocolTag,
        core: Arc<HaloCore>,
        open: GraphicalOpen,
        settings: DisplaySettings,
    ) -> Result<Self, HaloError> {
        let session = open_session(&core, protocol, &endpoint, &open, settings.plays_sound)?;
        let body = match &session {
            Session::Ssh(_) => Body::Terminal(Box::new(Terminal::new(80, 24))),
            Session::Graphical(g) => Body::Screen(ScreenState {
                fb: g.framebuffer(),
                capabilities: g.capabilities(),
                open,
                pressed: BTreeSet::new(),
                view: None,
                resize_generation: 0,
                video: true,
                cursor: None,
                cursor_serial: 0,
                actual_size: settings.actual_size,
                confirm_power: None,
                pending_type: None,
            }),
        };
        Ok(Self {
            id,
            vault,
            host,
            host_name,
            protocol,
            settings,
            endpoint,
            core,
            session,
            generation: 0,
            body,
            remote_title: None,
            state: SessionState::Connecting,
            prompt: None,
            closed: None,
            notice: None,
            pending_save: None,
        })
    }

    pub fn watch(&self) -> Watch {
        Watch {
            tab: self.id,
            generation: self.generation,
            session: self.session.clone(),
        }
    }

    /// The screen's frame watcher while it's on show (no prompt over it).
    pub fn frame_watch(&self) -> Option<FrameWatch> {
        match (&self.body, &self.prompt) {
            (Body::Screen(s), None) => Some(FrameWatch {
                key: self.texture_key(),
                fb: s.fb.clone(),
            }),
            _ => None,
        }
    }

    /// Each session's framebuffer gets its own texture.
    fn texture_key(&self) -> u64 {
        (self.id << 16) | (self.generation & 0xffff)
    }

    /// The tab's status dot: green connected, orange on the way, red closed,
    /// grey when the guest is off.
    pub fn tone(&self) -> crate::ui::Tone {
        use crate::ui::Tone;
        if self.closed.is_some() {
            return Tone::Problem;
        }
        match self.state {
            SessionState::Connected => Tone::Good,
            SessionState::GuestOff => Tone::Idle,
            _ => Tone::Working,
        }
    }

    pub fn title(&self) -> &str {
        self.remote_title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.host_name)
    }

    pub fn close(&self) {
        self.session.close();
    }

    fn graphical(&self) -> Option<&Arc<GraphicalSession>> {
        match &self.session {
            Session::Graphical(g) => Some(g),
            Session::Ssh(_) => None,
        }
    }

    /// Sends one input event, keeping track of held keys.
    fn send_input(&mut self, input: InputEvent) {
        if self.closed.is_some() {
            return;
        }
        let Some(g) = self.graphical().cloned() else {
            return;
        };
        if let (InputEvent::Key { usage, down }, Body::Screen(s)) = (&input, &mut self.body) {
            if *down {
                s.pressed.insert(*usage);
            } else {
                s.pressed.remove(usage);
            }
        }
        g.input(input);
    }

    /// `scale` is the window's scale factor.
    pub fn update(&mut self, message: TabMessage, scale: f32) -> Task<TabMessage> {
        match message {
            TabMessage::Event { generation, event } if generation == self.generation => {
                return self.handle(event);
            }
            TabMessage::Event { .. } => {}
            TabMessage::Terminal(action) => {
                let (Body::Terminal(term), Session::Ssh(ssh)) = (&mut self.body, &self.session)
                else {
                    return Task::none();
                };
                match action {
                    terminal::Action::Input(bytes) => {
                        if self.closed.is_none() {
                            term.scroll_to_bottom();
                            ssh.send(bytes);
                        }
                    }
                    terminal::Action::Resize { cols, rows, cell } => {
                        term.resize(cols, rows, cell);
                        ssh.resize(cols, rows);
                    }
                    terminal::Action::Scroll(lines) => term.scroll(lines),
                    terminal::Action::Select { point, side, start } => {
                        term.select(point, side, start);
                    }
                }
            }
            TabMessage::Screen(action) => return self.screen_action(action, scale),
            TabMessage::LocalClipboard(text) => {
                if let (Some(text), Some(g), true) =
                    (text, self.graphical(), self.settings.clipboard)
                {
                    let _ = g.send_clipboard(text);
                }
            }
            TabMessage::ResizeSettled(generation) => {
                let Body::Screen(s) = &self.body else {
                    return Task::none();
                };
                if generation == s.resize_generation {
                    if let (Some((view, scale)), Some(g)) = (s.view, self.graphical()) {
                        if let Some((w, h, percent)) =
                            self.settings.request(self.protocol, view, scale)
                        {
                            g.request_size(w, h, percent);
                        }
                    }
                }
            }
            TabMessage::Username(s) => {
                if let Some(Prompt::Credential {
                    username: Some(u), ..
                }) = &mut self.prompt
                {
                    *u = s;
                }
            }
            TabMessage::Secret(s) => {
                if let Some(Prompt::Credential { secret, .. }) = &mut self.prompt {
                    *secret = s;
                }
            }
            TabMessage::Save(on) => {
                if let Some(Prompt::Credential { save, .. }) = &mut self.prompt {
                    *save = on;
                }
            }
            TabMessage::SaveForMe(on) => {
                if let Some(Prompt::Credential {
                    save_for_me: Some(s),
                    ..
                }) = &mut self.prompt
                {
                    *s = on;
                }
            }
            TabMessage::KbdAnswer(i, s) => {
                if let Some(Prompt::Kbd { answers, .. }) = &mut self.prompt {
                    if let Some(a) = answers.get_mut(i) {
                        *a = s;
                    }
                }
            }
            TabMessage::Answer(id, accept) => {
                if debug_events() {
                    eprintln!("[tab {}] answer {id} {accept}", self.id);
                }
                if self.prompt.as_ref().map(Prompt::id) == Some(id) {
                    self.answer(accept);
                }
            }
            TabMessage::StartGuest => {
                if let Some(g) = self.graphical() {
                    g.power(halo_ffi::PowerActionRecord::Start);
                }
            }
            TabMessage::Toolbar(action) => return self.toolbar_action(action),
            TabMessage::TypeText(text) => {
                let Some(text) = text.filter(|t| !t.is_empty()) else {
                    self.notice = Some("The clipboard has no text to type.".into());
                    return Task::none();
                };
                let skipped = halo_ffi::pikvm_untypable_characters(text.clone());
                if skipped.is_empty() {
                    self.send_input(InputEvent::Text { text });
                } else if let Body::Screen(s) = &mut self.body {
                    s.pending_type = Some((text, skipped));
                }
            }
            TabMessage::ConfirmType(go) => {
                let pending = match &mut self.body {
                    Body::Screen(s) => s.pending_type.take(),
                    Body::Terminal(_) => None,
                };
                if let (true, Some((text, _))) = (go, pending) {
                    self.send_input(InputEvent::Text { text });
                }
            }
            TabMessage::ConfirmPower(go) => {
                let pending = match &mut self.body {
                    Body::Screen(s) => s.confirm_power.take(),
                    Body::Terminal(_) => None,
                };
                if let (true, Some(action), Some(g)) = (go, pending, self.graphical()) {
                    g.power(action);
                }
            }
            TabMessage::Reconnect => {
                if self.closed.is_some() {
                    self.reopen();
                } else {
                    self.session.reconnect();
                }
            }
        }
        Task::none()
    }

    fn screen_action(&mut self, action: screen::Action, scale: f32) -> Task<TabMessage> {
        match action {
            screen::Action::Input(input) => self.send_input(input),
            screen::Action::Focus(input) => {
                self.send_input(input);
                // The remote computer gets what was copied here meanwhile.
                if let Body::Screen(s) = &self.body {
                    if s.capabilities.clipboard_sync
                        && self.settings.clipboard
                        && self.closed.is_none()
                    {
                        return iced::clipboard::read().map(TabMessage::LocalClipboard);
                    }
                }
            }
            screen::Action::Blur => {
                let held: Vec<u32> = match &mut self.body {
                    Body::Screen(s) => std::mem::take(&mut s.pressed).into_iter().collect(),
                    Body::Terminal(_) => Vec::new(),
                };
                for usage in held {
                    self.send_input(InputEvent::Key { usage, down: false });
                }
            }
            screen::Action::Resize(view) => {
                let Body::Screen(s) = &mut self.body else {
                    return Task::none();
                };
                s.view = Some((view, scale));
                if !s.capabilities.remote_resize {
                    return Task::none();
                }
                s.resize_generation += 1;
                let generation = s.resize_generation;
                return Task::perform(blocking(|| std::thread::sleep(RESIZE_SETTLE)), move |()| {
                    TabMessage::ResizeSettled(generation)
                });
            }
        }
        Task::none()
    }

    /// Opens a new session after the last one closed, keeping the output.
    fn reopen(&mut self) {
        let open = match &self.body {
            Body::Screen(s) => {
                let mut open = s.open.clone();
                // The view may have changed since the first session opened.
                if let Some((view, scale)) = s.view {
                    let (w, h, percent) = self.settings.first(self.protocol, view, None, scale);
                    (open.width, open.height, open.scale_percent) = (w, h, percent);
                }
                open
            }
            Body::Terminal(_) => GraphicalOpen {
                width: 0,
                height: 0,
                scale_percent: 100,
                keyboard_layout: String::new(),
                phone: false,
            },
        };
        match open_session(
            &self.core,
            self.protocol,
            &self.endpoint,
            &open,
            self.settings.plays_sound,
        ) {
            Ok(session) => {
                self.session = session;
                self.generation += 1;
                self.closed = None;
                self.notice = None;
                self.state = SessionState::Connecting;
                match (&mut self.body, &self.session) {
                    (Body::Terminal(term), Session::Ssh(ssh)) => {
                        // A fresh shell: keep the old output, start on a new line.
                        let _ = term.feed(b"\r\n");
                        let (cols, rows) = term.size();
                        ssh.resize(cols, rows);
                    }
                    (Body::Screen(s), Session::Graphical(g)) => {
                        s.fb = g.framebuffer();
                        s.pressed.clear();
                        s.video = true;
                        s.cursor = None;
                    }
                    _ => {}
                }
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    fn handle(&mut self, event: SessionEvent) -> Task<TabMessage> {
        if debug_events() {
            eprintln!("[tab {}] {event:?}", self.id);
        }
        match event {
            SessionEvent::State { state } => {
                if state == SessionState::Connected {
                    self.notice = None;
                    self.commit_save_for_me();
                }
                self.state = state;
            }
            SessionEvent::Output { bytes } => {
                let (Body::Terminal(term), Session::Ssh(ssh)) = (&mut self.body, &self.session)
                else {
                    return Task::none();
                };
                let mut tasks = Vec::new();
                for effect in term.feed(&bytes) {
                    match effect {
                        Effect::Reply(reply) => ssh.send(reply),
                        Effect::Title(t) => self.remote_title = Some(t),
                        Effect::Copy(s) => tasks.push(iced::clipboard::write(s)),
                        Effect::Bell => {}
                    }
                }
                return Task::batch(tasks);
            }
            SessionEvent::Reconnected { .. } => {
                if matches!(self.body, Body::Terminal(_)) {
                    self.notice = Some("Reconnected. This is a new shell.".into());
                }
            }
            SessionEvent::TrustPrompt {
                prompt_id,
                host,
                port,
                key_type,
                fingerprint,
                kind,
            } => {
                self.prompt = Some(Prompt::Trust {
                    id: prompt_id,
                    host,
                    port,
                    key_type,
                    fingerprint,
                    old: match kind {
                        TrustKind::New => None,
                        TrustKind::Changed { old_fingerprint } => Some(old_fingerprint),
                    },
                });
            }
            SessionEvent::CertificatePrompt {
                prompt_id,
                host,
                port,
                sha256,
                subject,
                issuer,
                trusted_by_system,
                name_matches,
                kind,
                ..
            } => {
                self.prompt = Some(Prompt::Certificate {
                    id: prompt_id,
                    host,
                    port,
                    sha256,
                    subject,
                    issuer,
                    trusted_by_system,
                    name_matches,
                    old: match kind {
                        CertificateKind::New => None,
                        CertificateKind::Changed { old_sha256, .. } => Some(old_sha256),
                    },
                });
            }
            SessionEvent::InsecurePrompt {
                prompt_id,
                host,
                port,
                kind,
            } => {
                self.prompt = Some(Prompt::Insecure {
                    id: prompt_id,
                    host,
                    port,
                    kind,
                });
            }
            SessionEvent::CredentialPrompt {
                prompt_id,
                kind,
                reason,
                can_save,
                message,
                ..
            } => {
                // A shared vault's member: a Viewer can't write to the vault,
                // and one without every credential can keep a sign-in for
                // themselves instead.
                let access = self.core.access();
                let can_save = can_save && access.as_ref().is_none_or(|a| a.can_edit);
                let offers_for_me = access
                    .as_ref()
                    .is_some_and(|a| a.scope != halo_ffi::CredentialScope::All)
                    && matches!(
                        kind,
                        CredentialPromptKind::UsernamePassword { .. }
                            | CredentialPromptKind::ApiToken { .. }
                    );
                let token = matches!(kind, CredentialPromptKind::ApiToken { .. });
                let (title, username, username_label, secret_label) = match kind {
                    CredentialPromptKind::UsernamePassword { username_hint } => (
                        "Sign In".to_owned(),
                        Some(username_hint.unwrap_or_default()),
                        "User name",
                        "Password",
                    ),
                    CredentialPromptKind::KeyPassphrase { key_name } => {
                        (format!("Passphrase for {key_name}"), None, "", "Passphrase")
                    }
                    CredentialPromptKind::PasswordOnly { .. } => {
                        ("Sign In".to_owned(), None, "", "Password")
                    }
                    CredentialPromptKind::ApiToken { id_hint } => (
                        "Proxmox VE API Token".to_owned(),
                        Some(id_hint.unwrap_or_default()),
                        "Token ID (user@realm!name)",
                        "Secret",
                    ),
                };
                self.prompt = Some(Prompt::Credential {
                    id: prompt_id,
                    title,
                    username,
                    username_label,
                    secret_label,
                    secret: String::new(),
                    save: can_save,
                    can_save,
                    save_for_me: offers_for_me.then_some(false),
                    token,
                    rejected: reason == PromptReason::Rejected,
                    message,
                });
            }
            SessionEvent::KbdInteractivePrompt {
                prompt_id,
                name,
                instructions,
                prompts,
            } => {
                self.prompt = Some(Prompt::Kbd {
                    id: prompt_id,
                    name,
                    instructions,
                    answers: vec![String::new(); prompts.len()],
                    questions: prompts,
                });
            }
            SessionEvent::Closed { reason } => {
                self.prompt = None;
                self.forget_save_for_me();
                let certificates = matches!(self.protocol, ProtocolTag::Rdp | ProtocolTag::Proxmox);
                self.closed = Some(close_message(&reason, &self.host_name, certificates));
            }
            SessionEvent::Notice { message } => self.notice = Some(message),
            SessionEvent::StartGuestPrompt { prompt_id, name } => {
                self.prompt = Some(Prompt::StartGuest {
                    id: prompt_id,
                    name,
                });
            }
            SessionEvent::Clipboard { text } if self.settings.clipboard => {
                return iced::clipboard::write(text);
            }
            SessionEvent::Clipboard { .. } => {}
            SessionEvent::VideoSignal { online } => {
                if let Body::Screen(s) = &mut self.body {
                    s.video = online;
                }
            }
            SessionEvent::Cursor {
                width,
                height,
                hotspot_x,
                hotspot_y,
                rgba,
            } => {
                if let Body::Screen(s) = &mut self.body {
                    if s.capabilities.cursor_overlay {
                        s.cursor_serial += 1;
                        s.cursor = Some(Arc::new(RemoteCursor {
                            serial: s.cursor_serial,
                            width,
                            height,
                            hotspot_x,
                            hotspot_y,
                            rgba,
                        }));
                    }
                }
            }
            // The framebuffer follows the desktop by itself.
            SessionEvent::DesktopResized { .. }
            | SessionEvent::Bell
            | SessionEvent::GuestStatus { .. } => {}
        }
        Task::none()
    }

    /// Save for me, once the sign-in worked: keeps it for this member only,
    /// named for the computer.
    fn commit_save_for_me(&mut self) {
        let Some((username, mut secret, token)) = self.pending_save.take() else {
            return;
        };
        let secret_input = if token {
            halo_ffi::SecretInput::ApiToken {
                secret: secret.clone(),
            }
        } else {
            halo_ffi::SecretInput::Password {
                password: secret.clone(),
            }
        };
        secret.zeroize();
        let input = halo_ffi::CredentialInput {
            name: self.host_name.clone(),
            username,
            domain: None,
            secret: secret_input,
        };
        if let Err(e) = self.core.save_for_me(self.host.clone(), input) {
            self.notice = Some(format!("Couldn't save the sign-in for you: {e}"));
        }
    }

    fn forget_save_for_me(&mut self) {
        if let Some((_, mut secret, _)) = self.pending_save.take() {
            secret.zeroize();
        }
    }

    fn answer(&mut self, accept: bool) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        match &prompt {
            Prompt::Trust { id, .. }
            | Prompt::Certificate { id, .. }
            | Prompt::Insecure { id, .. }
            | Prompt::StartGuest { id, .. } => self.session.answer_trust(*id, accept),
            Prompt::Credential {
                id,
                username,
                secret,
                save,
                save_for_me,
                token,
                ..
            } => {
                self.forget_save_for_me();
                if accept && *save_for_me == Some(true) {
                    let user = username.clone().unwrap_or_default();
                    self.pending_save = Some((user, secret.clone(), *token));
                }
                self.session.answer_credential(
                    *id,
                    accept.then(|| CredentialAnswer {
                        username: username.clone().unwrap_or_default(),
                        secret: secret.clone(),
                        save: *save,
                    }),
                );
            }
            Prompt::Kbd { id, answers, .. } => {
                if let Session::Ssh(ssh) = &self.session {
                    ssh.answer_kbd_interactive(*id, accept.then(|| answers.clone()));
                }
            }
        }
    }

    fn toolbar_action(&mut self, action: ToolbarAction) -> Task<TabMessage> {
        match action {
            ToolbarAction::Keys(keys) => {
                for &usage in &keys {
                    self.send_input(InputEvent::Key { usage, down: true });
                }
                for &usage in keys.iter().rev() {
                    self.send_input(InputEvent::Key { usage, down: false });
                }
            }
            ToolbarAction::Power(PowerActionRecord::Start) => {
                if let Some(g) = self.graphical() {
                    g.power(PowerActionRecord::Start);
                }
            }
            ToolbarAction::Power(action) => {
                if let Body::Screen(s) = &mut self.body {
                    s.confirm_power = Some(action);
                }
            }
            ToolbarAction::Display(actual) => {
                if let Body::Screen(s) = &mut self.body {
                    s.actual_size = actual;
                }
            }
            ToolbarAction::SaveDisplay => {
                let (Body::Screen(s), Some(key)) =
                    (&self.body, display::scaling_key(self.protocol))
                else {
                    return Task::none();
                };
                let id = if s.actual_size {
                    "actual_size"
                } else {
                    "smart_sizing"
                };
                let saved = self.core.set_field(
                    halo_ffi::Target::Endpoint {
                        host: self.host.clone(),
                        endpoint: self.endpoint.clone(),
                    },
                    key.into(),
                    halo_ffi::FieldInput::Set {
                        value: halo_ffi::FieldValue::Choice { id: id.into() },
                    },
                );
                self.notice = Some(match saved {
                    Ok(()) => "Saved as this connection's display mode.".into(),
                    Err(e) => e.to_string(),
                });
            }
            ToolbarAction::TypeClipboard => {
                return iced::clipboard::read().map(TabMessage::TypeText);
            }
            // The window's mode is the app's: it handles this before the tab.
            ToolbarAction::FullScreen => {}
        }
        Task::none()
    }

    /// The tab's vault, computer and connection, to bring it back next launch.
    pub fn saved(&self) -> crate::restore::SavedTab {
        crate::restore::SavedTab {
            vault: self.vault.clone(),
            host: self.host.clone(),
            endpoint: self.endpoint.clone(),
        }
    }

    /// The menus above a remote screen.
    fn toolbar<'a>(&'a self, s: &'a ScreenState, full_screen: bool) -> Element<'a, TabMessage> {
        let menu = |items: Vec<MenuItem>, label: &str| {
            pick_list(items, None::<MenuItem>, |i: MenuItem| {
                TabMessage::Toolbar(i.action)
            })
            .placeholder(label.to_owned())
            .text_size(13)
            .padding([2, 8])
        };
        let mut bar = row![menu(
            key_items(self.protocol == ProtocolTag::ScreenSharing),
            "Send Keys"
        )]
        .spacing(8)
        .align_y(iced::Center);
        if self.protocol == ProtocolTag::Proxmox {
            let actions = [
                PowerActionRecord::Start,
                PowerActionRecord::Shutdown,
                PowerActionRecord::Reboot,
                PowerActionRecord::Reset,
                PowerActionRecord::Stop,
            ];
            bar = bar.push(menu(
                actions
                    .into_iter()
                    .map(|a| MenuItem {
                        label: power_label(a).into(),
                        action: ToolbarAction::Power(a),
                    })
                    .collect(),
                "Power",
            ));
        }
        let display = vec![
            MenuItem {
                label: "Fit to the Tab".into(),
                action: ToolbarAction::Display(false),
            },
            MenuItem {
                label: "Actual Size".into(),
                action: ToolbarAction::Display(true),
            },
            MenuItem {
                label: "Save as Connection Default".into(),
                action: ToolbarAction::SaveDisplay,
            },
        ];
        bar = bar.push(menu(
            display,
            if s.actual_size {
                "Display: Actual Size"
            } else {
                "Display: Fit"
            },
        ));
        if s.capabilities.type_text {
            bar = bar.push(
                button(text("Type Clipboard").size(13))
                    .style(button::secondary)
                    .padding([2, 8])
                    .on_press(TabMessage::Toolbar(ToolbarAction::TypeClipboard)),
            );
        }
        if self.settings.view_only {
            bar = bar.push(text("View only").size(13));
        }
        bar = bar.push(iced::widget::space::horizontal()).push(
            button(
                text(if full_screen {
                    "Exit Full Screen"
                } else {
                    "Full Screen"
                })
                .size(13),
            )
            .style(button::text)
            .padding([2, 8])
            .on_press(TabMessage::Toolbar(ToolbarAction::FullScreen)),
        );
        container(bar).padding([4, 8]).width(Fill).into()
    }

    fn status(&self) -> Option<String> {
        if let Some(closed) = &self.closed {
            return Some(closed.clone());
        }
        match &self.state {
            SessionState::Connecting => Some(format!("Connecting to {}…", self.host_name)),
            SessionState::Authenticating => Some("Signing in…".into()),
            SessionState::Reconnecting {
                attempt,
                next_retry_secs,
            } => Some(format!(
                "Connection lost. Reconnecting in {next_retry_secs}s (attempt {attempt})…"
            )),
            SessionState::GuestOff => Some(format!("{} is off.", self.host_name)),
            SessionState::Connected => match &self.body {
                Body::Screen(s) if !s.video => Some("No video from the computer.".into()),
                _ => None,
            },
        }
    }

    /// The tab's contents; `full_screen` is the window's mode, for the toolbar.
    pub fn view(&self, full_screen: bool) -> Element<'_, TabMessage> {
        let mut bar = row![].spacing(12).align_y(iced::Center);
        // A prompt says what the session is waiting for; "Connecting…" above it adds nothing.
        let status = if self.prompt.is_some() && self.closed.is_none() {
            None
        } else {
            self.status()
        };
        if let Some(s) = &status {
            bar = bar.push(text(s.clone()).width(Fill));
        }
        if let Some(n) = &self.notice {
            bar = bar.push(text(n.as_str()).size(13).width(Fill));
        }
        let mut asking = false;
        if let Body::Screen(s) = &self.body {
            if let Some(action) = s.confirm_power {
                asking = true;
                bar = bar
                    .push(text(format!("{} {}?", power_label(action), self.host_name)).width(Fill))
                    .push(
                        button("Cancel")
                            .style(button::secondary)
                            .on_press(TabMessage::ConfirmPower(false)),
                    )
                    .push(
                        button(power_label(action))
                            .style(button::danger)
                            .on_press(TabMessage::ConfirmPower(true)),
                    );
            }
            if let Some((_, skipped)) = &s.pending_type {
                asking = true;
                bar = bar
                    .push(
                        text(format!(
                            "The KVM can't type {}; they'll be skipped.",
                            skipped.join(" ")
                        ))
                        .width(Fill),
                    )
                    .push(
                        button("Cancel")
                            .style(button::secondary)
                            .on_press(TabMessage::ConfirmType(false)),
                    )
                    .push(button("Type the Rest").on_press(TabMessage::ConfirmType(true)));
            }
        }
        if self.state == SessionState::GuestOff && self.closed.is_none() {
            bar = bar.push(button("Start").on_press(TabMessage::StartGuest));
        }
        let reconnecting = matches!(self.state, SessionState::Reconnecting { .. });
        if self.closed.is_some() || reconnecting {
            bar = bar.push(
                button(if self.closed.is_some() {
                    "Reconnect"
                } else {
                    "Retry Now"
                })
                .on_press(TabMessage::Reconnect),
            );
        }
        let body: Element<'_, TabMessage> = match (&self.prompt, &self.body) {
            (Some(prompt), _) => container(prompt_view(prompt))
                .center(Fill)
                .padding(24)
                .into(),
            (None, Body::Terminal(term)) => TerminalView::new(term, TabMessage::Terminal)
                .ended(self.closed.is_some())
                .into(),
            (None, Body::Screen(s)) => {
                let actual = s
                    .actual_size
                    .then(|| s.view.map_or(1.0, |(_, scale)| scale));
                let screen = Screen::new(
                    self.texture_key(),
                    s.fb.clone(),
                    s.cursor.clone(),
                    actual,
                    TabMessage::Screen,
                );
                column![
                    self.toolbar(s, full_screen),
                    shader(screen).width(Fill).height(Fill)
                ]
                .into()
            }
        };
        if status.is_none() && self.notice.is_none() && !asking {
            body
        } else {
            column![
                container(bar)
                    .padding([8, 12])
                    .style(container::bordered_box)
                    .width(Fill),
                body
            ]
            .into()
        }
    }
}

/// A colon-separated fingerprint (`3F:9D:…`, 32 bytes for SHA-256) on lines of
/// 16 bytes, since text wraps only at spaces.
pub fn fingerprint_lines(hex: &str) -> String {
    let bytes: Vec<&str> = hex.split(':').collect();
    if bytes.len() <= 16 {
        return hex.to_owned();
    }
    bytes
        .chunks(16)
        .map(|line| line.join(":"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn buttons<'a>(id: u64, cancel: &'a str, accept: &'a str) -> Element<'a, TabMessage> {
    row![
        button(cancel)
            .style(button::secondary)
            .on_press(TabMessage::Answer(id, false)),
        button(accept).on_press(TabMessage::Answer(id, true)),
    ]
    .spacing(12)
    .into()
}

fn prompt_view(prompt: &Prompt) -> Element<'_, TabMessage> {
    let mono = Font::MONOSPACE;
    let id = prompt.id();
    let content = match prompt {
        Prompt::Trust {
            host,
            port,
            key_type,
            fingerprint,
            old,
            ..
        } => {
            let mut c = column![].spacing(12);
            c = match old {
                None => c
                    .push(text(format!("First connection to {host}:{port}")).size(22))
                    .push(text(
                        "Halo hasn't seen this server before. Check that the fingerprint \
                         matches the server's before you trust it.",
                    )),
                Some(old) => c
                    .push(text(format!("{host}:{port}'s host key changed")).size(22))
                    .push(text(
                        "This can mean the server was reinstalled, or that someone is \
                         intercepting the connection. Only trust the new key if you know why \
                         it changed.",
                    ))
                    .push(text(format!("Previous: {old}")).font(mono).size(13)),
            };
            c.push(
                text(format!("{key_type} {fingerprint}"))
                    .font(mono)
                    .size(13),
            )
            .push(buttons(id, "Cancel", "Trust and Connect"))
        }
        Prompt::Certificate {
            host,
            port,
            sha256,
            subject,
            issuer,
            trusted_by_system,
            name_matches,
            old,
            ..
        } => {
            let mut c = column![].spacing(12);
            c = match old {
                None => c
                    .push(text(format!("Check {host}:{port}'s certificate")).size(22))
                    .push(text(if *trusted_by_system && *name_matches {
                        "This certificate is trusted by your system."
                    } else {
                        "This certificate isn't trusted by your system, which is usual for \
                         a computer's own self-signed certificate. Check its fingerprint \
                         before you trust it."
                    })),
                Some(old) => c
                    .push(text(format!("{host}:{port}'s certificate changed")).size(22))
                    .push(text(
                        "Certificates are renewed from time to time, but a change can also \
                         mean someone is intercepting the connection.",
                    ))
                    .push(
                        text(format!("Previous SHA-256:\n{}", fingerprint_lines(old)))
                            .font(mono)
                            .size(13),
                    ),
            };
            if !name_matches {
                c = c.push(text(format!("It wasn't issued for {host}.")));
            }
            c.push(text(format!("Subject: {subject}")).size(13))
                .push(text(format!("Issuer: {issuer}")).size(13))
                .push(
                    text(format!("SHA-256:\n{}", fingerprint_lines(sha256)))
                        .font(mono)
                        .size(13),
                )
                .push(buttons(id, "Cancel", "Trust and Connect"))
        }
        Prompt::Insecure {
            host, port, kind, ..
        } => {
            let (title, body) = match kind {
                InsecureKind::Unencrypted => (
                    format!("{host}:{port} isn't encrypted"),
                    "Anyone on the network between you can see the screen and what you type, \
                     including passwords. Only continue on a network you trust.",
                ),
                InsecureKind::NoPassword => (
                    format!("{host}:{port} has no password"),
                    "Anyone who can reach this computer can control it.",
                ),
            };
            column![
                text(title).size(22),
                text(body),
                buttons(id, "Cancel", "Connect Anyway")
            ]
            .spacing(12)
        }
        Prompt::StartGuest { name, .. } => column![
            text(format!("{name} is off")).size(22),
            text("Start it and connect to its console?"),
            buttons(id, "Cancel", "Start"),
        ]
        .spacing(12),
        Prompt::Credential {
            title,
            username,
            username_label,
            secret_label,
            secret,
            save,
            can_save,
            save_for_me,
            rejected,
            message,
            ..
        } => {
            let mut c = column![text(title.as_str()).size(22)].spacing(12);
            if *rejected {
                c = c.push(text(
                    message
                        .clone()
                        .unwrap_or_else(|| "That didn't work. Try again.".into()),
                ));
            }
            if let Some(u) = username {
                c = c.push(text_input(username_label, u).on_input(TabMessage::Username));
            }
            c = c.push(
                text_input(secret_label, secret)
                    .secure(true)
                    .on_input(TabMessage::Secret)
                    .on_submit(TabMessage::Answer(id, true)),
            );
            if *can_save {
                c = c.push(
                    checkbox(*save)
                        .label("Save in this vault")
                        .on_toggle(TabMessage::Save),
                );
            }
            if let Some(on) = save_for_me {
                c = c.push(
                    checkbox(*on)
                        .label("Save for me")
                        .on_toggle(TabMessage::SaveForMe),
                );
            }
            c.push(buttons(id, "Cancel", "Sign In"))
        }
        Prompt::Kbd {
            name,
            instructions,
            questions,
            answers,
            ..
        } => {
            let title = if name.is_empty() {
                "Sign In"
            } else {
                name.as_str()
            };
            let mut c = column![text(title).size(22)].spacing(12);
            if !instructions.is_empty() {
                c = c.push(text(instructions.as_str()));
            }
            for (i, (q, a)) in questions.iter().zip(answers).enumerate() {
                c = c.push(text(q.text.as_str())).push(
                    text_input("", a)
                        .secure(!q.echo)
                        .on_input(move |s| TabMessage::KbdAnswer(i, s))
                        .on_submit(TabMessage::Answer(id, true)),
                );
            }
            c.push(buttons(id, "Cancel", "Continue"))
        }
    };
    content.max_width(480).into()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use halo_ffi::{FieldInput, FieldValue, Position, Target, VaultRegistry};
    use halo_rdp_testserver::{TestRdpConfig, TestRdpServer};
    use halo_ssh_testserver::{TestServer, TestUser};
    use halo_vnc_testserver::{TestVncConfig, TestVncServer};
    use iced::futures::StreamExt;

    use super::*;

    /// Opens a tab the way the app does, for the computer that owns `endpoint`.
    fn open_tab(
        id: u64,
        host_name: String,
        endpoint: String,
        protocol: ProtocolTag,
        core: Arc<HaloCore>,
        open: GraphicalOpen,
    ) -> Result<Tab, HaloError> {
        let host = core
            .children(None)
            .unwrap()
            .into_iter()
            .find(|r| r.endpoints.iter().any(|e| e.id == endpoint))
            .map(|r| r.id)
            .unwrap_or_default();
        let settings = DisplaySettings::read(&core, &host, &endpoint);
        Tab::open(
            id,
            "vault".into(),
            host,
            host_name,
            endpoint,
            protocol,
            core,
            open,
            settings,
        )
    }

    /// Feeds the tab its own events until `done` says so, answering prompts the
    /// way a user would: trust, connect anyway, sign in as `halo`.
    async fn run_until(tab: &mut Tab, password: &str, done: impl FnMut(&Tab) -> bool) {
        run_until_as(tab, "halo", password, done).await;
    }

    async fn run_until_as(
        tab: &mut Tab,
        user: &str,
        password: &str,
        mut done: impl FnMut(&Tab) -> bool,
    ) {
        let mut events = Box::pin(events(&tab.watch()));
        while !done(tab) {
            let (_, message) = events.next().await.expect("the session's events ended");
            let _ = tab.update(message, 1.0);
            match &tab.prompt {
                Some(
                    Prompt::Trust { .. }
                    | Prompt::Certificate { .. }
                    | Prompt::Insecure { .. }
                    | Prompt::StartGuest { .. },
                ) => {
                    let id = tab.prompt.as_ref().map(Prompt::id).unwrap();
                    let _ = tab.update(TabMessage::Answer(id, true), 1.0);
                }
                Some(Prompt::Credential { username, .. }) => {
                    if username.is_some() {
                        let _ = tab.update(TabMessage::Username(user.into()), 1.0);
                    }
                    let _ = tab.update(TabMessage::Secret(password.into()), 1.0);
                    let _ = tab.update(TabMessage::Save(false), 1.0);
                    let id = tab.prompt.as_ref().map(Prompt::id).unwrap();
                    let _ = tab.update(TabMessage::Answer(id, true), 1.0);
                }
                _ => {}
            }
        }
    }

    /// A vault with one computer on 127.0.0.1:`port`; returns its core and the
    /// connection's endpoint id.
    pub(crate) fn computer(
        dir: &tempfile::TempDir,
        protocol: ProtocolTag,
        port: u16,
    ) -> (Arc<HaloCore>, String) {
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let entry = registry.create_local("Test".into()).unwrap();
        let core = registry.core(entry.id).unwrap();
        core.create_vault("correct horse battery staple 42".into())
            .unwrap();
        let host = core
            .create_host(
                None,
                "test".into(),
                "127.0.0.1".into(),
                vec![protocol],
                Position::End,
            )
            .unwrap();
        let endpoint = core.node(host.clone()).unwrap().endpoints[0].id.clone();
        core.set_field(
            Target::Endpoint {
                host,
                endpoint: endpoint.clone(),
            },
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer {
                    value: i64::from(port),
                },
            },
        )
        .unwrap();
        (core, endpoint)
    }

    fn unsized_open() -> GraphicalOpen {
        GraphicalOpen {
            width: 0,
            height: 0,
            scale_percent: 100,
            keyboard_layout: "en-US".into(),
            phone: false,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_ssh_tab_signs_in_echoes_typing_and_reports_the_end() {
        let server = TestServer::start(vec![TestUser::password("halo", "halo-test")]).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::Ssh, server.port());

        let mut tab = open_tab(
            1,
            "test".into(),
            endpoint,
            ProtocolTag::Ssh,
            core,
            unsized_open(),
        )
        .unwrap();
        let _ = tab.update(
            TabMessage::Terminal(terminal::Action::Resize {
                cols: 60,
                rows: 10,
                cell: (8.0, 17.0),
            }),
            1.0,
        );
        let screen = |t: &Tab| match &t.body {
            Body::Terminal(term) => term.screen_text(),
            Body::Screen(_) => String::new(),
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            run_until(&mut tab, "halo-test", |t| {
                t.state == SessionState::Connected
            })
            .await;
            let input = terminal::Action::Input(b"hello halo\r".to_vec());
            let _ = tab.update(TabMessage::Terminal(input), 1.0);
            run_until(&mut tab, "halo-test", |t| screen(t).contains("hello halo")).await;
            let input = terminal::Action::Input(b"exit\r".to_vec());
            let _ = tab.update(TabMessage::Terminal(input), 1.0);
            run_until(&mut tab, "halo-test", |t| t.closed.is_some()).await;
        })
        .await
        .expect("the session took too long");

        assert_eq!(tab.closed.as_deref(), Some("Session ended."));
        let Body::Terminal(term) = &tab.body else {
            panic!("an SSH tab has a terminal");
        };
        assert_eq!(term.size(), (60, 10));
        // Typing into a closed session goes nowhere.
        let input = terminal::Action::Input(b"ignored".to_vec());
        let _ = tab.update(TabMessage::Terminal(input), 1.0);
        assert!(!screen(&tab).contains("ignored"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_vnc_tab_shows_the_remote_screen_and_sends_input() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::Vnc, server.port());

        let mut tab = open_tab(
            1,
            "test".into(),
            endpoint,
            ProtocolTag::Vnc,
            core,
            unsized_open(),
        )
        .unwrap();
        let Body::Screen(screen) = &tab.body else {
            panic!("a VNC tab has a screen");
        };
        let fb = screen.fb.clone();
        tokio::time::timeout(Duration::from_secs(20), async {
            run_until(&mut tab, "halotest", |t| {
                t.state == SessionState::Connected && fb.size() == (320, 200)
            })
            .await;
        })
        .await
        .expect("the session took too long");

        // The test pattern arrives after the size: wait until not every pixel is the same.
        let patterned = |fb: &Framebuffer| {
            fb.read(1, |f| {
                let first = &f.pixels[..4];
                (0..f.height as usize).any(|y| {
                    f.pixels[y * f.stride..y * f.stride + f.width as usize * 4]
                        .chunks(4)
                        .any(|p| p != first)
                })
            })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !patterned(&fb) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the screen never showed the test pattern"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // A click that takes focus, a key, and the release when focus goes.
        let click = InputEvent::Button {
            button: halo_ffi::MouseButton::Left,
            down: true,
        };
        let _ = tab.update(
            TabMessage::Screen(screen::Action::Input(InputEvent::PointerMove {
                x: 10,
                y: 20,
            })),
            1.0,
        );
        let _ = tab.update(TabMessage::Screen(screen::Action::Focus(click)), 1.0);
        let a = InputEvent::Key {
            usage: 0x04,
            down: true,
        };
        let _ = tab.update(TabMessage::Screen(screen::Action::Input(a)), 1.0);
        let _ = tab.update(TabMessage::Screen(screen::Action::Blur), 1.0);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let log = server.log();
            let keys_done = log
                .keys
                .iter()
                .filter(|(_, sym)| *sym == u32::from(b'a'))
                .count()
                >= 2;
            if keys_done
                && log
                    .pointer
                    .iter()
                    .any(|&(mask, x, y)| mask & 1 == 1 && (x, y) == (10, 20))
            {
                assert!(log.keys.contains(&(true, u32::from(b'a'))));
                assert!(
                    log.keys.contains(&(false, u32::from(b'a'))),
                    "Blur released the key"
                );
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "input didn't arrive: {}",
                log.report()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tab.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_rdp_tab_signs_in_shows_the_desktop_and_resizes_it() {
        let server = TestRdpServer::start(TestRdpConfig::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::Rdp, server.port());
        let open = GraphicalOpen {
            width: 800,
            height: 600,
            ..unsized_open()
        };

        let mut tab = open_tab(1, "test".into(), endpoint, ProtocolTag::Rdp, core, open).unwrap();
        let Body::Screen(screen) = &tab.body else {
            panic!("an RDP tab has a screen");
        };
        let fb = screen.fb.clone();
        tokio::time::timeout(Duration::from_secs(30), async {
            run_until(&mut tab, "halo-test", |t| {
                t.state == SessionState::Connected && fb.size() == (800, 600)
            })
            .await;
        })
        .await
        .expect("the session took too long");
        assert_eq!(server.log().initial_sizes, vec![(800, 600)]);

        // A key (HID a is scancode 0x1E), and text copied here before the click.
        let a = InputEvent::Key {
            usage: 0x04,
            down: true,
        };
        let _ = tab.update(TabMessage::Screen(screen::Action::Input(a)), 1.0);
        let _ = tab.update(TabMessage::Screen(screen::Action::Blur), 1.0);
        let _ = tab.update(TabMessage::LocalClipboard(Some("from halo".into())), 1.0);
        // The window grows; once the burst settles the desktop follows.
        let view = Size::new(1000.0, 700.0);
        let _ = tab.update(TabMessage::Screen(screen::Action::Resize(view)), 2.0);
        let _ = tab.update(TabMessage::ResizeSettled(1), 2.0);
        let cad = key_items(false)
            .into_iter()
            .find(|i| i.label == "Ctrl+Alt+Del")
            .unwrap()
            .action;
        let _ = tab.update(TabMessage::Toolbar(cad), 1.0);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let log = server.log();
            let keys =
                log.keys.contains(&(true, 0x1E, false)) && log.keys.contains(&(false, 0x1E, false));
            let clipboard = log.clipboard.iter().any(|c| c == "from halo");
            let resized = log.layouts.contains(&(2000, 1400, Some(200)));
            // Ctrl+Alt+Del from the Send Keys menu: Delete is an extended key.
            let cad = [(true, 0x1D, false), (true, 0x38, false), (true, 0x53, true)]
                .iter()
                .all(|k| log.keys.contains(k))
                && log.keys.contains(&(false, 0x53, true));
            if keys && clipboard && resized && cad {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the server didn't get everything: {}",
                log.report()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tab.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxmox_tab_opens_the_chosen_guests_console() {
        use halo_proxmox_testserver::{Script, TestPveServer};

        let server = TestPveServer::start(Script::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::Proxmox, server.port());
        crate::guests::tests::choose(&core, &endpoint, "web-01").await;

        let mut tab = open_tab(
            1,
            "web-01".into(),
            endpoint,
            ProtocolTag::Proxmox,
            core,
            unsized_open(),
        )
        .unwrap();
        let Body::Screen(screen) = &tab.body else {
            panic!("a Proxmox tab has a screen");
        };
        let fb = screen.fb.clone();
        tokio::time::timeout(Duration::from_secs(30), async {
            run_until(&mut tab, "unused", |t| t.state == SessionState::Connected).await;
        })
        .await
        .expect("the console took too long");
        wait_for(
            || patterned(&fb),
            "the console never showed the test pattern",
        )
        .await;

        // Shut Down asks first; Cancel does nothing, confirming stops the guest.
        let shut_down = ToolbarAction::Power(PowerActionRecord::Shutdown);
        let _ = tab.update(TabMessage::Toolbar(shut_down.clone()), 1.0);
        let _ = tab.update(TabMessage::ConfirmPower(false), 1.0);
        let _ = tab.update(TabMessage::Toolbar(shut_down), 1.0);
        assert_eq!(
            server.power(100),
            Some(halo_proxmox_testserver::Power::Running)
        );
        let _ = tab.update(TabMessage::ConfirmPower(true), 1.0);
        wait_for(
            || server.power(100) == Some(halo_proxmox_testserver::Power::Stopped),
            "the guest didn't shut down",
        )
        .await;
        tab.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_guest_is_started_when_the_user_agrees() {
        use halo_proxmox_testserver::{Power, Script, TestPveServer};

        let server = TestPveServer::start(Script::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::Proxmox, server.port());
        crate::guests::tests::choose(&core, &endpoint, "db-01").await;
        assert_eq!(server.power(101), Some(Power::Stopped));

        let mut tab = open_tab(
            1,
            "db-01".into(),
            endpoint,
            ProtocolTag::Proxmox,
            core,
            unsized_open(),
        )
        .unwrap();
        // Driven by hand rather than `run_until`, to see the prompt before answering it.
        let mut asked = false;
        let mut events = Box::pin(events(&tab.watch()));
        tokio::time::timeout(Duration::from_secs(30), async {
            while tab.state != SessionState::Connected {
                let (_, message) = events.next().await.expect("the session's events ended");
                let _ = tab.update(message, 1.0);
                if matches!(tab.prompt, Some(Prompt::StartGuest { .. })) {
                    assert_eq!(
                        server.power(101),
                        Some(Power::Stopped),
                        "not started unasked"
                    );
                    asked = true;
                    // A stale answer (a second click on an earlier prompt's
                    // Cancel) leaves this prompt alone.
                    let id = tab.prompt.as_ref().map(Prompt::id).unwrap();
                    let _ = tab.update(TabMessage::Answer(id.wrapping_add(1), false), 1.0);
                    assert!(
                        matches!(tab.prompt, Some(Prompt::StartGuest { .. })),
                        "a stale Cancel declined the start prompt"
                    );
                    let _ = tab.update(TabMessage::Answer(id, true), 1.0);
                }
            }
        })
        .await
        .expect("the console took too long");
        assert!(asked, "the tab asked before starting the guest");
        assert_eq!(server.power(101), Some(Power::Running));
        tab.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pikvm_tab_decodes_the_kvms_video() {
        use halo_pikvm_testserver::{Script, TestKvmd};

        let server = TestKvmd::start(Script::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) = computer(&dir, ProtocolTag::PiKvm, server.port());
        let mut tab = open_tab(
            1,
            "kvm".into(),
            endpoint,
            ProtocolTag::PiKvm,
            core,
            unsized_open(),
        )
        .unwrap();
        let Body::Screen(screen) = &tab.body else {
            panic!("a PiKVM tab has a screen");
        };
        let fb = screen.fb.clone();
        tokio::time::timeout(Duration::from_secs(30), async {
            run_until_as(&mut tab, "admin", "halo-test-password", |t| {
                t.state == SessionState::Connected
            })
            .await;
        })
        .await
        .expect("the KVM took too long");
        // The clip fades from red to blue: a decoded frame is one of them, not
        // the stand-in decoder's flat grey-blue or the first black frame.
        let center = |fb: &Framebuffer| {
            fb.read(1, |f| {
                if (f.width, f.height) != (320, 240) {
                    return None;
                }
                let at = 120 * f.stride + 160 * 4;
                Some([f.pixels[at], f.pixels[at + 1], f.pixels[at + 2]])
            })
        };
        wait_for(
            || center(&fb).is_some_and(|[b, _, r]| r > 150 || b > 150),
            "the KVM's video never decoded",
        )
        .await;
        assert_ne!(
            center(&fb).map(|[b, g, r]| [b, g, r, 0xFF]),
            // `halo_h264::StubDecoder`'s fill.
            Some([0x40, 0x80, 0xC0, 0xFF]),
            "decoded by OpenH264, not the stand-in"
        );
        tab.close();
    }

    /// Not every pixel of the framebuffer is the same.
    fn patterned(fb: &Framebuffer) -> bool {
        fb.read(1, |f| {
            let first = &f.pixels[..4];
            (0..f.height as usize).any(|y| {
                f.pixels[y * f.stride..y * f.stride + f.width as usize * 4]
                    .chunks(4)
                    .any(|p| p != first)
            })
        })
    }

    async fn wait_for(mut done: impl FnMut() -> bool, failure: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(tokio::time::Instant::now() < deadline, "{failure}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[test]
    fn long_fingerprints_break_into_lines_of_sixteen_bytes() {
        let sha256 = (0..32)
            .map(|i| format!("{i:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let lines = fingerprint_lines(&sha256);
        assert_eq!(lines.lines().count(), 2);
        assert!(lines.starts_with("00:01:"));
        assert!(lines.lines().nth(1).unwrap().starts_with("10:11:"));
        assert_eq!(fingerprint_lines("AB:CD"), "AB:CD");
    }
}

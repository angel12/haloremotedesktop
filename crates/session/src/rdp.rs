//! RDP for the session layer (spec §5–§7): certificate trust before sign-in,
//! NLA with one re-prompt, saving, auto-reconnect cookies, sound and input.

use std::sync::{Arc, Mutex};

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::input::{
    button, key, pointer_move, text_events, usage_to_scancode, Button, WheelAccumulator,
};
use halo_proto_rdp::layout::layout_id;
use halo_proto_rdp::rail::{ExecResult, RailCommand, RailEvent, RemoteApp, SystemCommand};
use halo_proto_rdp::windows::WindowTracker;
use halo_proto_rdp::{
    connect, AudioQueue, CertInfo, ConnectParams, Handshake, RdpCredential, RdpError, RdpEvent,
    RdpReader, RdpWriter, ReconnectCookie,
};

pub use halo_proto_rdp::Audio;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CertificateKind, CredentialPromptKind, InputEvent, MouseButton, NetworkKind, PromptReason,
    RemoteAppCommand, RemoteSize, RemoteWindow, SessionEvent, SessionState, TermSize,
};
use crate::prompts::{CertificateRequest, CredentialRequest};
use crate::ssh::{notice_text, EnvError, SaveOffer};

/// A host and port: typed passwords, accepted certificates and reconnect
/// cookies belong to one server.
type Server = (String, u16);

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct RdpTarget {
    pub host: String,
    pub port: u16,
    /// Network Level Authentication (CredSSP).
    pub nla: bool,
    pub credential: Option<RdpCredential>,
    pub save: SaveOffer,
    /// 16, 24 or 32.
    pub color_depth: u32,
    /// The `Fixed` resolution, when set.
    pub fixed_size: Option<(u32, u32)>,
    /// `FitWindow`: follow the app's size requests.
    pub follow_window: bool,
    pub audio: Audio,
    pub clipboard: bool,
    /// A BCP-47 tag, or "auto" for the hardware keyboard's layout.
    pub keyboard_layout: String,
    /// Launch a program as a RemoteApp instead of showing the desktop.
    pub remote_app: Option<RemoteAppTarget>,
}

/// A RemoteApp program and how to reach it through a Connection Broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAppTarget {
    /// A path or published alias such as `||Notepad`.
    pub program: String,
    pub arguments: String,
    /// The broker's routing string (`loadbalanceinfo`).
    pub load_balance_info: Option<String>,
}

/// What Halo remembers about a pinned certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedCertInfo {
    pub sha256: String,
    pub not_after_ms: i64,
}

/// The vault, as seen by an RDP session.
pub trait RdpEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<RdpTarget, EnvError>;
    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
    /// Pins `cert` for this server, replacing any pin.
    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &RdpCredential) -> Result<(), EnvError>;
}

/// How the app opened the session: the view's size and scale, and the
/// hardware keyboard's layout.
#[derive(Debug, Clone)]
pub struct RdpOpen {
    pub size: RemoteSize,
    /// A BCP-47 tag such as "de-CH".
    pub keyboard: String,
}

/// RDP for the session layer. Owns the session's framebuffer and sound
/// queue, which reconnects keep.
pub struct RdpDriver<E: RdpEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    audio: Arc<AudioQueue>,
    open: RdpOpen,
    typed: Option<(Server, RdpCredential)>,
    /// The certificate accepted in this session, whatever the vault says.
    accepted: Option<(Server, CertInfo)>,
    cookie: Arc<Mutex<Option<(Server, ReconnectCookie)>>>,
    cached: Option<RdpTarget>,
}

impl<E: RdpEnvironment> RdpDriver<E> {
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>, audio: Arc<AudioQueue>, open: RdpOpen) -> Self {
        Self {
            env,
            fb,
            audio,
            open,
            typed: None,
            accepted: None,
            cookie: Arc::new(Mutex::new(None)),
            cached: None,
        }
    }

    fn params(&self, target: &RdpTarget, wanted: Option<RemoteSize>) -> ConnectParams {
        let size = wanted.unwrap_or(self.open.size);
        let (width, height) = target.fixed_size.unwrap_or((size.width, size.height));
        let mut p = ConnectParams::new(target.host.clone(), target.port);
        p.nla = target.nla;
        p.desktop = DisplayRequest::fit(width, height, size.scale_percent);
        p.color_depth = target.color_depth;
        p.audio = target.audio;
        p.clipboard = target.clipboard;
        let tag = match target.keyboard_layout.trim() {
            "" | "auto" => self.open.keyboard.as_str(),
            tag => tag,
        };
        p.keyboard_layout = layout_id(tag);
        if let Some(app) = &target.remote_app {
            p.remote_app = Some(RemoteApp {
                program: app.program.clone(),
                arguments: app.arguments.clone(),
                working_dir: String::new(),
            });
            p.load_balance_info.clone_from(&app.load_balance_info);
        }
        p.reconnect_cookie = self
            .cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|(s, _)| *s == server_of(target))
            .map(|(_, c)| c.clone());
        p
    }

    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
    fn known(&mut self, target: &RdpTarget, cert: &CertInfo) -> Result<(), CertificateKind> {
        let server = server_of(target);
        let earlier = self.accepted.as_ref().filter(|(s, _)| *s == server);
        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
            return Ok(());
        }
        // A certificate that differs from one accepted earlier in this session
        // is a change, whatever the vault says (it may be locked).
        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
            old_sha256: old.sha256.clone(),
            old_not_after_ms: old.not_after_ms,
        });
        match self.env.pinned_cert(&target.host, target.port) {
            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
                self.accepted = Some((server, cert.clone()));
                Ok(())
            }
            Ok(Some(pin)) => Err(CertificateKind::Changed {
                old_sha256: pin.sha256,
                old_not_after_ms: pin.not_after_ms,
            }),
            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
        }
    }

    /// A new connection whose certificate is already trusted.
    async fn trusted(
        &mut self,
        params: &ConnectParams,
        target: &RdpTarget,
    ) -> Result<Handshake, ConnectError> {
        let hs = connect(params).await.map_err(from_rdp)?;
        match self.known(target, hs.certificate()) {
            Ok(()) => Ok(hs),
            Err(_) => Err(ConnectError::HostKeyChanged),
        }
    }

    /// Connects and makes sure the certificate is trusted, asking if needed.
    /// The connection is dropped while the user decides.
    async fn connect_trusted(
        &mut self,
        ctx: &ConnectCtx<'_>,
        params: &ConnectParams,
        target: &RdpTarget,
    ) -> Result<Handshake, ConnectError> {
        let hs = connect(params).await.map_err(from_rdp)?;
        let kind = match self.known(target, hs.certificate()) {
            Ok(()) => return Ok(hs),
            Err(kind) => kind,
        };
        // A reconnect never asks.
        if ctx.reconnect {
            return Err(ConnectError::HostKeyChanged);
        }
        let cert = hs.certificate().clone();
        let trusted_by_system = hs.system_trust().await;
        drop(hs);
        let trusted = ctx
            .prompts
            .certificate(CertificateRequest {
                host: target.host.clone(),
                port: target.port,
                sha256: cert.sha256.clone(),
                subject: cert.subject.clone(),
                issuer: cert.issuer.clone(),
                not_before_ms: cert.not_before_ms,
                not_after_ms: cert.not_after_ms,
                trusted_by_system,
                name_matches: cert.name_matches,
                kind,
            })
            .await;
        if !trusted {
            return Err(ConnectError::TrustRejected);
        }
        if let Err(e) = self.env.pin_cert(&target.host, target.port, &cert) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this certificate", &e),
            });
        }
        self.accepted = Some((server_of(target), cert));
        self.trusted(params, target).await
    }
}

fn server_of(target: &RdpTarget) -> Server {
    (target.host.clone(), target.port)
}

/// `DOMAIN\user` as the user would type it.
fn display_name(c: &RdpCredential) -> String {
    match &c.domain {
        Some(d) if !d.is_empty() => format!("{d}\\{}", c.username),
        _ => c.username.clone(),
    }
}

fn from_rdp(e: RdpError) -> ConnectError {
    match e {
        RdpError::Dns => ConnectError::Network(NetworkKind::Dns),
        RdpError::Refused => ConnectError::Network(NetworkKind::Refused),
        RdpError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        RdpError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        RdpError::Lost => ConnectError::Network(NetworkKind::Lost),
        RdpError::AuthFailed(message) => ConnectError::AuthFailed(message),
        RdpError::Unsupported(what) => ConnectError::Unsupported(what),
        RdpError::Protocol(what) => ConnectError::Internal(what),
    }
}

impl<E: RdpEnvironment> Driver for RdpDriver<E> {
    type Reader = RdpSessionReader;
    type Writer = RdpSessionWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(RdpSessionReader, RdpSessionWriter), ConnectError> {
        let target = match self.env.resolve() {
            Ok(target) => {
                self.cached = Some(target.clone());
                target
            }
            Err(e) => match &self.cached {
                Some(target) => target.clone(),
                None => return Err(ConnectError::Internal(e.to_string())),
            },
        };
        let params = self.params(&target, ctx.wanted);
        let mut hs = Some(self.connect_trusted(&ctx, &params, &target).await?);
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }

        let server = server_of(&target);
        let mut next = self
            .typed
            .as_ref()
            .filter(|(s, _)| *s == server)
            .map(|(_, c)| c.clone())
            .or_else(|| target.credential.clone());
        let mut reason = PromptReason::Missing;
        let mut message = None;
        let connected = loop {
            let nla = hs.as_ref().map_or(target.nla, Handshake::uses_nla);
            let (cred, typed, save) = match next.take() {
                Some(cred) => (Some(cred), false, false),
                // Without NLA, Windows asks on its own sign-in screen.
                None if !nla => (None, false, false),
                // A reconnect never prompts.
                None if ctx.reconnect => return Err(ConnectError::AuthFailed(message)),
                None => {
                    // No socket is held open across a prompt.
                    hs = None;
                    let answer = ctx
                        .prompts
                        .credential(CredentialRequest {
                            kind: CredentialPromptKind::UsernamePassword {
                                username_hint: target.credential.as_ref().map(display_name),
                            },
                            reason,
                            can_save: target.save.can_save,
                            saving_replaces: target.save.replaces,
                            message: message.take(),
                        })
                        .await
                        .ok_or(ConnectError::Cancelled)?;
                    let cred = RdpCredential::new(&answer.username, "", answer.secret);
                    (Some(cred), true, answer.save && target.save.can_save)
                }
            };
            let conn = match hs.take() {
                Some(conn) => conn,
                None => self.trusted(&params, &target).await?,
            };
            match conn.sign_in(cred.as_ref()).await {
                Ok(connected) => {
                    if let (Some(cred), true) = (&cred, typed) {
                        if save {
                            if let Err(e) = self.env.save_typed(cred) {
                                ctx.events.push(SessionEvent::Notice {
                                    message: notice_text("save the password", &e),
                                });
                            }
                        }
                        self.typed = Some((server.clone(), cred.clone()));
                    }
                    break connected;
                }
                Err(RdpError::AuthFailed(why)) => {
                    // What failed isn't tried again.
                    self.typed = None;
                    reason = PromptReason::Rejected;
                    message = why;
                }
                Err(e) => return Err(from_rdp(e)),
            }
        };

        if let Some(queue) = connected.audio() {
            let session = self.audio.clone();
            tokio::spawn(async move {
                while let Some(chunk) = queue.next().await {
                    session.push(chunk);
                }
            });
        }
        let connected_size = RemoteSize {
            width: params.desktop.width,
            height: params.desktop.height,
            scale_percent: params.desktop.scale_percent,
        };
        let (reader, writer) = connected.start(self.fb.clone());
        Ok((
            RdpSessionReader {
                inner: reader,
                server,
                cookie: self.cookie.clone(),
                windows: WindowTracker::default(),
            },
            RdpSessionWriter {
                inner: writer,
                // A RemoteApp's desktop is the screen's, whatever the window.
                follow_window: target.follow_window
                    && target.fixed_size.is_none()
                    && target.remote_app.is_none(),
                clipboard: target.clipboard,
                last_size: connected_size,
                at: (0, 0),
                wheel: WheelAccumulator::default(),
            },
        ))
    }
}

pub struct RdpSessionReader {
    windows: WindowTracker,
    inner: RdpReader,
    server: Server,
    cookie: Arc<Mutex<Option<(Server, ReconnectCookie)>>>,
}

impl Reader for RdpSessionReader {
    async fn next(&mut self) -> ReadEvent {
        loop {
            return match self.inner.next().await {
                RdpEvent::Resized { width, height } => {
                    ReadEvent::Event(SessionEvent::DesktopResized { width, height })
                }
                RdpEvent::Cursor {
                    width,
                    height,
                    hotspot_x,
                    hotspot_y,
                    rgba,
                } => ReadEvent::Event(SessionEvent::Cursor {
                    width,
                    height,
                    hotspot_x,
                    hotspot_y,
                    rgba,
                }),
                RdpEvent::ClipboardEcho => ReadEvent::Event(SessionEvent::ClipboardEcho),
                RdpEvent::ClipboardFiles(enabled) => {
                    ReadEvent::Event(SessionEvent::ClipboardFiles { enabled })
                }
                RdpEvent::RichClipboard(parts) => {
                    ReadEvent::Event(SessionEvent::RichClipboard { parts })
                }
                RdpEvent::Clipboard(text) => ReadEvent::Event(SessionEvent::Clipboard { text }),
                RdpEvent::Windows(orders) => {
                    if !self.windows.apply(&orders) {
                        continue;
                    }
                    let snapshot = self.windows.snapshot();
                    ReadEvent::Event(SessionEvent::RemoteWindows {
                        windows: snapshot.windows.iter().map(remote_window).collect(),
                        active: snapshot.active,
                    })
                }
                RdpEvent::RemoteApp(RailEvent::ExecResult {
                    result, program, ..
                }) if result != ExecResult::Success => ReadEvent::Event(SessionEvent::Notice {
                    message: launch_failure(result, &program),
                }),
                RdpEvent::RemoteApp(_) => continue,
                RdpEvent::ReconnectCookie => {
                    if let Some(c) = self.inner.reconnect_cookie() {
                        *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((self.server.clone(), c));
                    }
                    continue;
                }
                RdpEvent::Ended(message) => ReadEvent::Ended(message),
                // Drops are retried; malformed data or missing support is not.
                RdpEvent::Lost(e) => {
                    let e = from_rdp(e);
                    if e.is_retryable() {
                        ReadEvent::Lost
                    } else {
                        ReadEvent::Failed(e)
                    }
                }
            };
        }
    }
}

fn remote_window(w: &halo_proto_rdp::windows::RemoteWindow) -> RemoteWindow {
    RemoteWindow {
        id: w.id,
        owner: w.owner,
        title: w.title.clone(),
        x: w.x,
        y: w.y,
        width: w.width,
        height: w.height,
        topmost: w.topmost(),
        transient: w.transient(),
        minimized: w.minimized(),
    }
}

/// What the user is told when a RemoteApp program won't start.
fn launch_failure(result: ExecResult, program: &str) -> String {
    let why = match result {
        ExecResult::NotInAllowList => "it isn't published on the server",
        ExecResult::FileNotFound => "the server couldn't find it",
        ExecResult::SessionLocked => "the remote session is locked",
        ExecResult::HookNotLoaded => "the server's RemoteApp support didn't start",
        _ => "the server couldn't start it",
    };
    format!("{program} didn't open: {why}.")
}

fn rail_command(command: RemoteAppCommand) -> RailCommand {
    let system = |window_id, command| RailCommand::System { window_id, command };
    match command {
        RemoteAppCommand::Activate { window_id, active } => {
            RailCommand::Activate { window_id, active }
        }
        RemoteAppCommand::Close { window_id } => system(window_id, SystemCommand::Close),
        RemoteAppCommand::Minimize { window_id } => system(window_id, SystemCommand::Minimize),
        RemoteAppCommand::Maximize { window_id } => system(window_id, SystemCommand::Maximize),
        RemoteAppCommand::Restore { window_id } => system(window_id, SystemCommand::Restore),
    }
}

pub struct RdpSessionWriter {
    inner: RdpWriter,
    follow_window: bool,
    clipboard: bool,
    /// The size last asked for (or connected at), so repeats are skipped.
    last_size: RemoteSize,
    at: (u16, u16),
    wheel: WheelAccumulator,
}

fn rdp_button(b: MouseButton) -> Button {
    match b {
        MouseButton::Left => Button::Left,
        MouseButton::Middle => Button::Middle,
        MouseButton::Right => Button::Right,
        MouseButton::Back => Button::Back,
        MouseButton::Forward => Button::Forward,
    }
}

impl Writer for RdpSessionWriter {
    async fn write(&mut self, _data: Vec<u8>) {}

    async fn resize(&mut self, _size: TermSize) {}

    async fn close(&mut self) {
        self.inner.close().await;
    }

    async fn input(&mut self, event: InputEvent) {
        let events = match event {
            InputEvent::Key { usage, down } => match usage_to_scancode(usage) {
                Some(code) => vec![key(code, down)],
                None => return,
            },
            InputEvent::Text { text } => text_events(&text),
            InputEvent::PointerMove { x, y } => {
                let clamp = |v: u32| v.min(u32::from(u16::MAX)) as u16;
                self.at = (clamp(x), clamp(y));
                vec![pointer_move(self.at.0, self.at.1)]
            }
            InputEvent::Button { button: b, down } => {
                vec![button(rdp_button(b), down, self.at.0, self.at.1)]
            }
            InputEvent::Scroll { dx, dy } => self.wheel.add(dx, dy, self.at.0, self.at.1),
            InputEvent::RemoteApp(command) => {
                self.inner.rail(rail_command(command)).await;
                return;
            }
        };
        self.inner.input(events).await;
    }

    async fn send_rich_clipboard(&mut self, parts: Vec<halo_proto_rdp::clipboard::ClipboardPart>) {
        if self.clipboard {
            self.inner.rich_clipboard(parts).await;
        }
    }
    async fn send_clipboard(&mut self, text: String) {
        if self.clipboard {
            self.inner.clipboard(text).await;
        }
    }

    async fn request_size(&mut self, size: RemoteSize) {
        // Fixed and MatchDisplay keep the size the session started with.
        if !self.follow_window || size == self.last_size {
            return;
        }
        self.last_size = size;
        self.inner
            .resize(DisplayRequest::fit(
                size.width,
                size.height,
                size.scale_percent,
            ))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_show_as_typed() {
        let pw = || zeroize::Zeroizing::new(String::new());
        assert_eq!(
            display_name(&RdpCredential::new("CORP\\alice", "", pw())),
            "CORP\\alice"
        );
        assert_eq!(
            display_name(&RdpCredential::new("alice@outlook.com", "", pw())),
            "alice@outlook.com"
        );
    }

    #[test]
    fn rdp_errors_map_to_connect_errors() {
        assert_eq!(
            from_rdp(RdpError::Refused),
            ConnectError::Network(NetworkKind::Refused)
        );
        assert_eq!(
            from_rdp(RdpError::AuthFailed(Some("x".into()))),
            ConnectError::AuthFailed(Some("x".into()))
        );
        assert!(!from_rdp(RdpError::Protocol("x".into())).is_retryable());
    }
}

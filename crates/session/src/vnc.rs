use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::client::MAX_DIMENSION;
use halo_proto_vnc::input::{text_keys, KeyCase};
use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
use halo_proto_vnc::{connect, Authed, ConnectParams, Handshake, VncError, VncEvent};
use zeroize::Zeroizing;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CredentialPromptKind, InputEvent, InsecureKind, MouseButton, NetworkKind, PromptReason,
    RemoteSize, SessionEvent, SessionState, TermSize,
};
use crate::prompts::CredentialRequest;
use crate::ssh::{notice_text, EnvError, SaveOffer};

/// VNC passwords: only the first 8 bytes count.
pub const VNC_PASSWORD_LEN: u8 = 8;

/// Longest server sign-in message shown to the user, in characters.
pub const MAX_SERVER_MESSAGE: usize = 120;

/// The server's reason for refusing a sign-in, if it's worth showing: one
/// short line of printable text (Apple sends reasons like "too many viewers").
pub fn server_message(reason: &str) -> Option<String> {
    let text = reason.trim();
    if text.is_empty()
        || text.chars().count() > MAX_SERVER_MESSAGE
        || text
            .chars()
            .any(|c| c.is_control() || is_invisible_format(c))
    {
        return None;
    }
    Some(text.to_owned())
}

/// Unicode format characters that draw nothing but can reorder or hide the
/// text around them (soft hyphen, bidi marks and overrides, zero-width
/// characters, invisible operators, BOM), so a server can't spoof its message.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// A host and port: approvals and typed passwords belong to one server, so
/// editing the connection's address never carries them to another.
type Server = (String, u16);

/// Which protocol the endpoint is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VncKind {
    Vnc,
    ScreenSharing,
}

/// How a Screen Sharing endpoint signs in (VNC always uses a VNC password).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VncSignIn {
    /// Security type 30: a Mac user name and password.
    MacUser,
    /// Security type 2: the VNC password set in Screen Sharing's settings.
    VncPassword,
}

/// A user name (empty for a VNC password) and password.
#[derive(Clone, PartialEq, Eq)]
pub struct VncCredential {
    pub username: String,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for VncCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VncCredential")
            .field("username", &self.username)
            .field("password", &"***")
            .finish()
    }
}

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct VncTarget {
    pub host: String,
    pub port: u16,
    pub kind: VncKind,
    pub sign_in: VncSignIn,
    /// No input or clipboard is sent.
    pub view_only: bool,
    pub credential: Option<VncCredential>,
    pub save: SaveOffer,
}

impl VncTarget {
    fn uses_ard(&self) -> bool {
        self.kind == VncKind::ScreenSharing && self.sign_in == VncSignIn::MacUser
    }
}

/// The vault, as seen by a VNC or Screen Sharing session.
pub trait VncEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<VncTarget, EnvError>;
    /// Whether the user already accepted `kind` for this server.
    fn insecure_acked(&self, host: &str, port: u16, kind: InsecureKind) -> Result<bool, EnvError>;
    fn ack_insecure(&self, host: &str, port: u16, kind: InsecureKind) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError>;
}

/// VNC and Screen Sharing for the session layer. Owns the session's
/// framebuffer, which reconnects keep, and remembers what the user typed and
/// accepted so reconnects never ask again.
pub struct VncDriver<E: VncEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    /// What the user typed (never a saved credential, which is read afresh
    /// for every attempt so edits apply).
    typed: Option<(Server, VncCredential)>,
    acked: HashSet<(Server, InsecureKind)>,
    cached: Option<VncTarget>,
}

impl<E: VncEnvironment> VncDriver<E> {
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>) -> Self {
        Self {
            env,
            fb,
            typed: None,
            acked: HashSet::new(),
            cached: None,
        }
    }

    /// Whether `kind` is already accepted, in this session or in the vault
    /// (remembered for the session, so a locked vault can't undo it).
    fn known(&mut self, target: &VncTarget, kind: InsecureKind) -> bool {
        let key = (server_of(target), kind);
        if self.acked.contains(&key)
            || matches!(
                self.env.insecure_acked(&target.host, target.port, kind),
                Ok(true)
            )
        {
            self.acked.insert(key);
            return true;
        }
        false
    }

    /// Asks once per server (and once per session if the vault can't say).
    async fn approve(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &VncTarget,
        kind: InsecureKind,
    ) -> Result<(), ConnectError> {
        if self.known(target, kind) {
            return Ok(());
        }
        if ctx.reconnect {
            return Err(ConnectError::TrustRejected);
        }
        if !ctx
            .prompts
            .insecure(target.host.clone(), target.port, kind)
            .await
        {
            return Err(ConnectError::TrustRejected);
        }
        if let Err(e) = self.env.ack_insecure(&target.host, target.port, kind) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this choice", &e),
            });
        }
        self.acked.insert((server_of(target), kind));
        Ok(())
    }
}

fn server_of(target: &VncTarget) -> Server {
    (target.host.clone(), target.port)
}

pub(crate) fn from_vnc(e: VncError) -> ConnectError {
    match e {
        VncError::Dns => ConnectError::Network(NetworkKind::Dns),
        VncError::Refused => ConnectError::Network(NetworkKind::Refused),
        VncError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        VncError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        VncError::Lost => ConnectError::Network(NetworkKind::Lost),
        VncError::AuthFailed(why) => ConnectError::AuthFailed(server_message(&why)),
        VncError::Unsupported(what) => ConnectError::Unsupported(what),
        VncError::Protocol(what) => ConnectError::Internal(what),
    }
}

/// The security type to use, given what the server offers.
fn choose(target: &VncTarget, offered: &[u8]) -> Result<u8, ConnectError> {
    let want = if target.uses_ard() { SEC_ARD } else { SEC_VNC };
    if offered.contains(&want) {
        Ok(want)
    } else if target.kind == VncKind::Vnc && offered.contains(&SEC_NONE) {
        Ok(SEC_NONE)
    } else {
        Err(ConnectError::Unsupported("security type".into()))
    }
}

/// A new connection, which must still offer the chosen security type.
async fn fresh(
    params: &ConnectParams,
    target: &VncTarget,
    ty: u8,
) -> Result<Handshake, ConnectError> {
    let hs = connect(params).await.map_err(from_vnc)?;
    if choose(target, hs.offered())? == ty {
        Ok(hs)
    } else {
        Err(ConnectError::Unsupported("security type".into()))
    }
}

async fn sign_in(hs: Handshake, ty: u8, cred: &VncCredential) -> Result<Authed, VncError> {
    match ty {
        SEC_ARD => hs.auth_ard(&cred.username, &cred.password).await,
        SEC_VNC => hs.auth_vnc(&cred.password).await,
        _ => hs.auth_none().await,
    }
}

impl<E: VncEnvironment> Driver for VncDriver<E> {
    type Reader = VncSessionReader;
    type Writer = VncSessionWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(VncSessionReader, VncSessionWriter), ConnectError> {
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
        // Before anything is sent: the session isn't encrypted.
        self.approve(&ctx, &target, InsecureKind::Unencrypted)
            .await?;

        let mut params = ConnectParams::new(target.host.clone(), target.port);
        // A Mac signed in as a user speaks Apple's revision, which carries
        // the pasteboard; anything else stays on RFB 3.8.
        params.apple = target.uses_ard();
        let mut hs = connect(&params).await.map_err(from_vnc)?;
        let ty = choose(&target, hs.offered())?;
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }

        // No socket is held open across a prompt: ask, then connect afresh.
        let authed = if ty == SEC_NONE {
            if !self.known(&target, InsecureKind::NoPassword) {
                drop(hs);
                self.approve(&ctx, &target, InsecureKind::NoPassword)
                    .await?;
                hs = fresh(&params, &target, ty).await?;
            }
            hs.auth_none().await.map_err(from_vnc)?
        } else {
            let server = server_of(&target);
            let mut next = self
                .typed
                .as_ref()
                .filter(|(s, _)| *s == server)
                .map(|(_, cred)| cred.clone())
                .or_else(|| target.credential.clone());
            let mut reason = PromptReason::Missing;
            let mut message = None;
            let mut hs = Some(hs);
            loop {
                let (cred, typed, save) = match next.take() {
                    Some(cred) => (cred, false, false),
                    // A reconnect never prompts.
                    None if ctx.reconnect => return Err(ConnectError::AuthFailed(message)),
                    None => {
                        hs = None;
                        let kind = if ty == SEC_ARD {
                            CredentialPromptKind::UsernamePassword {
                                username_hint: target
                                    .credential
                                    .as_ref()
                                    .map(|c| c.username.clone()),
                            }
                        } else {
                            CredentialPromptKind::PasswordOnly {
                                max_len: Some(VNC_PASSWORD_LEN),
                            }
                        };
                        let answer = ctx
                            .prompts
                            .credential(CredentialRequest {
                                kind,
                                reason,
                                can_save: target.save.can_save,
                                saving_replaces: target.save.replaces,
                                message: message.take(),
                            })
                            .await
                            .ok_or(ConnectError::Cancelled)?;
                        let cred = VncCredential {
                            username: if ty == SEC_ARD {
                                answer.username
                            } else {
                                String::new()
                            },
                            password: answer.secret,
                        };
                        (cred, true, answer.save && target.save.can_save)
                    }
                };
                let conn = match hs.take() {
                    Some(conn) => conn,
                    None => fresh(&params, &target, ty).await?,
                };
                match sign_in(conn, ty, &cred).await {
                    Ok(authed) => {
                        if typed && save {
                            if let Err(e) = self.env.save_typed(&cred) {
                                ctx.events.push(SessionEvent::Notice {
                                    message: notice_text("save the password", &e),
                                });
                            }
                        }
                        if typed {
                            self.typed = Some((server.clone(), cred));
                        }
                        break authed;
                    }
                    Err(VncError::AuthFailed(why)) => {
                        // What failed isn't tried again.
                        self.typed = None;
                        reason = PromptReason::Rejected;
                        message = server_message(&why);
                    }
                    Err(e) => return Err(from_vnc(e)),
                }
            }
        };

        Ok(start_session(authed, self.fb.clone(), target.view_only))
    }
}

/// Starts the signed-in connection and wraps it for the session layer. Shared
/// with the Proxmox console, which signs in over a WebSocket.
pub(crate) fn start_session(
    authed: Authed,
    fb: Arc<Framebuffer>,
    view_only: bool,
) -> (VncSessionReader, VncSessionWriter) {
    let (width, height) = (u32::from(authed.width), u32::from(authed.height));
    let (reader, writer) = authed.start(fb);
    (
        VncSessionReader {
            inner: reader,
            first: Some(SessionEvent::DesktopResized { width, height }),
        },
        VncSessionWriter {
            inner: writer,
            view_only,
            buttons: 0,
            at: (0, 0),
            case: KeyCase::default(),
        },
    )
}

pub struct VncSessionReader {
    inner: halo_proto_vnc::VncReader,
    /// The desktop size, reported first on every connection.
    first: Option<SessionEvent>,
}

impl Reader for VncSessionReader {
    async fn next(&mut self) -> ReadEvent {
        if let Some(e) = self.first.take() {
            return ReadEvent::Event(e);
        }
        match self.inner.next().await {
            VncEvent::Resized { width, height } => {
                ReadEvent::Event(SessionEvent::DesktopResized { width, height })
            }
            VncEvent::Cursor {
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
            VncEvent::Bell => ReadEvent::Event(SessionEvent::Bell),
            VncEvent::ClipboardText(text) => ReadEvent::Event(SessionEvent::Clipboard { text }),
            // Drops are retried; malformed data or missing support is not.
            VncEvent::Lost(e) => {
                let e = from_vnc(e);
                if e.is_retryable() {
                    ReadEvent::Lost
                } else {
                    ReadEvent::Failed(e)
                }
            }
        }
    }
}

pub struct VncSessionWriter {
    inner: halo_proto_vnc::VncWriter,
    view_only: bool,
    buttons: u8,
    at: (u16, u16),
    case: KeyCase,
}

fn button_mask(b: MouseButton) -> u8 {
    use halo_proto_vnc::input::MouseButton as M;
    match b {
        MouseButton::Left => M::Left,
        MouseButton::Middle => M::Middle,
        MouseButton::Right => M::Right,
        MouseButton::Back => M::Back,
        MouseButton::Forward => M::Forward,
    }
    .mask()
}

impl Writer for VncSessionWriter {
    async fn write(&mut self, _data: Vec<u8>) {}

    async fn resize(&mut self, _size: TermSize) {}

    async fn close(&mut self) {
        self.inner.close();
    }

    async fn input(&mut self, event: InputEvent) {
        if self.view_only {
            return;
        }
        let w = &self.inner;
        match event {
            InputEvent::Key { usage, down } => {
                if let Some(sym) = self.case.keysym(usage, down) {
                    w.key(down, sym);
                }
            }
            InputEvent::Text { text } => {
                for (down, sym) in text_keys(&text) {
                    w.key(down, sym);
                }
            }
            InputEvent::PointerMove { x, y } => {
                self.at = (x.min(u16::MAX.into()) as u16, y.min(u16::MAX.into()) as u16);
                w.pointer(self.buttons, self.at.0, self.at.1);
            }
            InputEvent::Button { button, down } => {
                let bit = button_mask(button);
                if down {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
                w.pointer(self.buttons, self.at.0, self.at.1);
            }
            InputEvent::Scroll { dx, dy } => {
                w.scroll(self.buttons, self.at.0, self.at.1, dx, dy);
            }
            // RemoteApp windows exist only over RDP.
            InputEvent::RemoteApp(_) => {}
        }
    }

    async fn send_clipboard(&mut self, text: String) {
        if !self.view_only {
            self.inner.cut_text(&text);
        }
    }

    async fn request_size(&mut self, size: RemoteSize) {
        // View-only leaves the remote desktop as it is. RFB has no scale.
        if self.view_only {
            return;
        }
        let clamp = |v: u32| v.clamp(1, MAX_DIMENSION) as u16;
        self.inner
            .set_desktop_size(clamp(size.width), clamp(size.height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(kind: VncKind, sign_in: VncSignIn) -> VncTarget {
        VncTarget {
            host: "mac".into(),
            port: 5900,
            kind,
            sign_in,
            view_only: false,
            credential: None,
            save: SaveOffer::default(),
        }
    }

    #[test]
    fn the_security_type_follows_the_setting() {
        let ss = target(VncKind::ScreenSharing, VncSignIn::MacUser);
        assert_eq!(choose(&ss, &[SEC_ARD, SEC_VNC]), Ok(SEC_ARD));
        assert_eq!(
            choose(&ss, &[SEC_VNC]),
            Err(ConnectError::Unsupported("security type".into()))
        );
        let ss_vnc = target(VncKind::ScreenSharing, VncSignIn::VncPassword);
        assert_eq!(choose(&ss_vnc, &[SEC_ARD, SEC_VNC]), Ok(SEC_VNC));
        assert!(
            choose(&ss_vnc, &[SEC_NONE]).is_err(),
            "Screen Sharing never uses type 1"
        );
        let vnc = target(VncKind::Vnc, VncSignIn::MacUser);
        assert_eq!(choose(&vnc, &[SEC_NONE, SEC_VNC]), Ok(SEC_VNC));
        assert_eq!(choose(&vnc, &[SEC_NONE]), Ok(SEC_NONE));
    }

    #[test]
    fn vnc_errors_map_to_connect_errors() {
        assert_eq!(
            from_vnc(VncError::Refused),
            ConnectError::Network(NetworkKind::Refused)
        );
        assert_eq!(
            from_vnc(VncError::AuthFailed("too many viewers".into())),
            ConnectError::AuthFailed(Some("too many viewers".into()))
        );
        assert!(!from_vnc(VncError::Protocol("x".into())).is_retryable());
    }

    #[test]
    fn only_short_printable_server_messages_are_kept() {
        assert_eq!(
            server_message("  too many viewers \n"),
            Some("too many viewers".into())
        );
        assert_eq!(server_message(""), None);
        assert_eq!(server_message("evil\u{202E}txt.exe"), None);
        assert_eq!(server_message("zero\u{200B}width"), None);
        assert_eq!(server_message("bad\u{1b}[31mred"), None);
        assert_eq!(
            server_message(&"x".repeat(MAX_SERVER_MESSAGE)).map(|m| m.len()),
            Some(MAX_SERVER_MESSAGE)
        );
        assert_eq!(server_message(&"x".repeat(MAX_SERVER_MESSAGE + 1)), None);
    }

    #[test]
    fn credentials_hide_the_password() {
        let c = VncCredential {
            username: "spencer".into(),
            password: Zeroizing::new("hunter2".into()),
        };
        assert!(!format!("{c:?}").contains("hunter2"));
    }
}

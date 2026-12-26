use std::fmt;
use std::sync::{Arc, Weak};

use halo_core_model::{
    CredRef, Credential, CredentialSecret, EffectiveConnection, EffectiveSettings, Node, Origin,
    SecretText, Tree,
};
use halo_proto_rdp::clipboard::ClipboardPart;
use halo_session as hs;
use halo_session::{EnvError, HostKeyInfo, SaveOffer, SshEnvironment, SshTarget, Typed};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{ChangeSet, Creds, HaloCore};
use crate::tree::{parse_id, update_node};

#[uniffi::remote(Enum)]
pub enum ClipboardPart {
    Text { text: String },
    Html { data: Vec<u8> },
    Rtf { data: Vec<u8> },
    Png { data: Vec<u8> },
    Dib { data: Vec<u8> },
    DibV5 { data: Vec<u8> },
    File { name: String, data: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SessionState {
    Connecting,
    Authenticating,
    Connected,
    Reconnecting {
        attempt: u32,
        next_retry_secs: u32,
    },
    /// The remote machine is switched off (Proxmox); the session waits for Start or Close.
    GuestOff,
}

/// Whether a remote machine is running, as its host says (Proxmox).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GuestPower {
    Running,
    Stopped,
    Paused,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkKind {
    Dns,
    Refused,
    Timeout,
    Unreachable,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CloseReason {
    Network {
        kind: NetworkKind,
    },
    /// `message` is the server's reason, when it gave one worth showing.
    AuthFailed {
        message: Option<String>,
    },
    TrustRejected,
    HostKeyChanged,
    Unsupported {
        what: String,
    },
    /// A shell exited, or Windows ended the session on purpose; `message`
    /// says why, when known (RDP).
    RemoteClosed {
        exit_status: Option<u32>,
        message: Option<String>,
    },
    UserClosed,
    Internal {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TrustKind {
    New,
    Changed { old_fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CertificateKind {
    New,
    /// `old_not_after_ms`: when the pinned certificate expires or expired (Unix ms).
    Changed {
        old_sha256: String,
        old_not_after_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CredentialPromptKind {
    UsernamePassword {
        username_hint: Option<String>,
    },
    KeyPassphrase {
        key_name: String,
    },
    /// A password with no user name (VNC). Only `max_len` bytes count, if set.
    PasswordOnly {
        max_len: Option<u8>,
    },
    /// An API token for a hypervisor (Proxmox); `id_hint` is the token id, if known.
    ApiToken {
        id_hint: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InsecureKind {
    Unencrypted,
    NoPassword,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PromptReason {
    Missing,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KbdQuestion {
    pub text: String,
    pub echo: bool,
}

/// One RemoteApp window, in remote desktop pixels.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteWindow {
    pub id: u32,
    /// The window it belongs to, `0` for none (dialogs and menus have one).
    pub owner: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Stays above other windows.
    pub topmost: bool,
    /// A menu, tooltip or other captionless popup.
    pub transient: bool,
    /// Minimized on the server; restore it with `RemoteAppCommand::Restore`.
    pub minimized: bool,
}

impl From<hs::RemoteWindow> for RemoteWindow {
    fn from(w: hs::RemoteWindow) -> Self {
        Self {
            id: w.id,
            owner: w.owner,
            title: w.title,
            x: w.x,
            y: w.y,
            width: w.width,
            height: w.height,
            topmost: w.topmost,
            transient: w.transient,
            minimized: w.minimized,
        }
    }
}

#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SessionEvent {
    State {
        state: SessionState,
    },
    Output {
        bytes: Vec<u8>,
    },
    /// A reconnect succeeded and the shell is new; `at_ms` is Unix time.
    Reconnected {
        at_ms: i64,
    },
    TrustPrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        key_type: String,
        fingerprint: String,
        kind: TrustKind,
    },
    CredentialPrompt {
        prompt_id: u64,
        kind: CredentialPromptKind,
        reason: PromptReason,
        can_save: bool,
        saving_replaces: bool,
        /// What the server said when it refused the last attempt (VNC).
        message: Option<String>,
    },
    KbdInteractivePrompt {
        prompt_id: u64,
        name: String,
        instructions: String,
        prompts: Vec<KbdQuestion>,
    },
    Closed {
        reason: CloseReason,
    },
    /// A non-fatal message for the user, shown as a banner. Never contains secrets.
    Notice {
        message: String,
    },
    /// Trust this server's TLS certificate (RDP)? Answer with `answer_trust`.
    /// Times are Unix ms.
    CertificatePrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        sha256: String,
        subject: String,
        issuer: String,
        not_before_ms: i64,
        not_after_ms: i64,
        trusted_by_system: bool,
        name_matches: bool,
        kind: CertificateKind,
    },
    /// Go ahead with an unencrypted or passwordless connection? Answer with `answer_trust`.
    InsecurePrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        kind: InsecureKind,
    },
    /// Start this stopped guest before connecting (Proxmox)? Answer with `answer_trust`.
    StartGuestPrompt {
        prompt_id: u64,
        name: String,
    },
    /// The remote machine's power state, when it changes (Proxmox).
    GuestStatus {
        state: GuestPower,
        uptime_secs: u64,
    },
    /// The remote desktop has a new size; the framebuffer has a new epoch.
    DesktopResized {
        width: u32,
        height: u32,
    },
    /// The remote cursor as straight RGBA; empty `rgba` hides it.
    Cursor {
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        rgba: Vec<u8>,
    },
    /// The server returned our text. Preserve any newer local pasteboard.
    ClipboardEcho,
    /// Whether the session negotiated clipboard file streaming.
    ClipboardFiles {
        enabled: bool,
    },
    RichClipboard {
        parts: Vec<ClipboardPart>,
    },
    Clipboard {
        text: String,
    },
    Bell,
    /// Whether the computer behind a KVM is sending video; the tab shows
    /// "No video from the computer" while `online` is false.
    VideoSignal {
        online: bool,
    },
    /// RemoteApp: the windows to draw now, bottom of the Z order first, and
    /// the one with focus. Replaces the previous list.
    RemoteWindows {
        windows: Vec<RemoteWindow>,
        active: Option<u32>,
    },
}

/// Desktop event tracing uses Debug. Keep all session content out of diagnostics,
/// including server messages, window titles, terminal output and clipboard data.
impl fmt::Debug for SessionEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::State { .. } => f.write_str("State"),
            Self::Output { bytes } => write!(f, "Output ({} bytes)", bytes.len()),
            Self::Reconnected { .. } => f.write_str("Reconnected"),
            Self::TrustPrompt { .. } => f.write_str("TrustPrompt"),
            Self::CredentialPrompt { .. } => f.write_str("CredentialPrompt"),
            Self::KbdInteractivePrompt { .. } => f.write_str("KbdInteractivePrompt"),
            Self::Closed { .. } => f.write_str("Closed"),
            Self::Notice { .. } => f.write_str("Notice"),
            Self::CertificatePrompt { .. } => f.write_str("CertificatePrompt"),
            Self::InsecurePrompt { .. } => f.write_str("InsecurePrompt"),
            Self::StartGuestPrompt { .. } => f.write_str("StartGuestPrompt"),
            Self::GuestStatus { .. } => f.write_str("GuestStatus"),
            Self::DesktopResized { .. } => f.write_str("DesktopResized"),
            Self::Cursor { .. } => f.write_str("Cursor"),
            Self::ClipboardEcho => f.write_str("ClipboardEcho"),
            Self::ClipboardFiles { .. } => f.write_str("ClipboardFiles"),
            Self::RichClipboard { parts } => write!(f, "RichClipboard (parts={})", parts.len()),
            Self::Clipboard { text } => write!(f, "Clipboard ({} bytes)", text.len()),
            Self::Bell => f.write_str("Bell"),
            Self::VideoSignal { .. } => f.write_str("VideoSignal"),
            Self::RemoteWindows { .. } => f.write_str("RemoteWindows"),
        }
    }
}

/// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
#[derive(uniffi::Record)]
pub struct CredentialAnswer {
    pub username: String,
    pub secret: String,
    pub save: bool,
}

impl fmt::Debug for CredentialAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialAnswer")
            .field("username", &self.username)
            .field("secret", &"***")
            .field("save", &self.save)
            .finish()
    }
}

impl From<hs::NetworkKind> for NetworkKind {
    fn from(k: hs::NetworkKind) -> Self {
        match k {
            hs::NetworkKind::Dns => Self::Dns,
            hs::NetworkKind::Refused => Self::Refused,
            hs::NetworkKind::Timeout => Self::Timeout,
            hs::NetworkKind::Unreachable => Self::Unreachable,
            hs::NetworkKind::Lost => Self::Lost,
        }
    }
}

impl From<hs::CloseReason> for CloseReason {
    fn from(r: hs::CloseReason) -> Self {
        match r {
            hs::CloseReason::Network(kind) => Self::Network { kind: kind.into() },
            hs::CloseReason::AuthFailed(message) => Self::AuthFailed { message },
            hs::CloseReason::TrustRejected => Self::TrustRejected,
            hs::CloseReason::HostKeyChanged => Self::HostKeyChanged,
            hs::CloseReason::Unsupported(what) => Self::Unsupported { what },
            hs::CloseReason::RemoteClosed {
                exit_status,
                message,
            } => Self::RemoteClosed {
                exit_status,
                message,
            },
            hs::CloseReason::UserClosed => Self::UserClosed,
            hs::CloseReason::Internal(message) => Self::Internal { message },
        }
    }
}

impl From<hs::SessionState> for SessionState {
    fn from(s: hs::SessionState) -> Self {
        match s {
            hs::SessionState::Connecting => Self::Connecting,
            hs::SessionState::Authenticating => Self::Authenticating,
            hs::SessionState::Connected => Self::Connected,
            hs::SessionState::Reconnecting {
                attempt,
                next_retry_secs,
            } => Self::Reconnecting {
                attempt,
                next_retry_secs,
            },
            hs::SessionState::GuestOff => Self::GuestOff,
        }
    }
}

impl From<hs::GuestPower> for GuestPower {
    fn from(p: hs::GuestPower) -> Self {
        match p {
            hs::GuestPower::Running => Self::Running,
            hs::GuestPower::Stopped => Self::Stopped,
            hs::GuestPower::Paused => Self::Paused,
            hs::GuestPower::Unknown => Self::Unknown,
        }
    }
}

impl From<hs::SessionEvent> for SessionEvent {
    fn from(e: hs::SessionEvent) -> Self {
        match e {
            hs::SessionEvent::State(state) => Self::State {
                state: state.into(),
            },
            hs::SessionEvent::Output(bytes) => Self::Output { bytes },
            hs::SessionEvent::Reconnected { at_ms } => Self::Reconnected { at_ms },
            hs::SessionEvent::TrustPrompt {
                prompt_id,
                host,
                port,
                key_type,
                fingerprint,
                kind,
            } => Self::TrustPrompt {
                prompt_id,
                host,
                port,
                key_type,
                fingerprint,
                kind: match kind {
                    hs::TrustKind::New => TrustKind::New,
                    hs::TrustKind::Changed { old_fingerprint } => {
                        TrustKind::Changed { old_fingerprint }
                    }
                },
            },
            hs::SessionEvent::CredentialPrompt {
                prompt_id,
                kind,
                reason,
                can_save,
                saving_replaces,
                message,
            } => Self::CredentialPrompt {
                prompt_id,
                kind: match kind {
                    hs::CredentialPromptKind::UsernamePassword { username_hint } => {
                        CredentialPromptKind::UsernamePassword { username_hint }
                    }
                    hs::CredentialPromptKind::KeyPassphrase { key_name } => {
                        CredentialPromptKind::KeyPassphrase { key_name }
                    }
                    hs::CredentialPromptKind::PasswordOnly { max_len } => {
                        CredentialPromptKind::PasswordOnly { max_len }
                    }
                    hs::CredentialPromptKind::ApiToken { id_hint } => {
                        CredentialPromptKind::ApiToken { id_hint }
                    }
                },
                reason: match reason {
                    hs::PromptReason::Missing => PromptReason::Missing,
                    hs::PromptReason::Rejected => PromptReason::Rejected,
                },
                can_save,
                saving_replaces,
                message,
            },
            hs::SessionEvent::KbdInteractivePrompt {
                prompt_id,
                name,
                instructions,
                prompts,
            } => Self::KbdInteractivePrompt {
                prompt_id,
                name,
                instructions,
                prompts: prompts
                    .into_iter()
                    .map(|q| KbdQuestion {
                        text: q.text,
                        echo: q.echo,
                    })
                    .collect(),
            },
            hs::SessionEvent::Closed(reason) => Self::Closed {
                reason: reason.into(),
            },
            hs::SessionEvent::Notice { message } => Self::Notice { message },
            hs::SessionEvent::CertificatePrompt {
                prompt_id,
                host,
                port,
                sha256,
                subject,
                issuer,
                not_before_ms,
                not_after_ms,
                trusted_by_system,
                name_matches,
                kind,
            } => Self::CertificatePrompt {
                prompt_id,
                host,
                port,
                sha256,
                subject,
                issuer,
                not_before_ms,
                not_after_ms,
                trusted_by_system,
                name_matches,
                kind: match kind {
                    hs::CertificateKind::New => CertificateKind::New,
                    hs::CertificateKind::Changed {
                        old_sha256,
                        old_not_after_ms,
                    } => CertificateKind::Changed {
                        old_sha256,
                        old_not_after_ms,
                    },
                },
            },
            hs::SessionEvent::InsecurePrompt {
                prompt_id,
                host,
                port,
                kind,
            } => Self::InsecurePrompt {
                prompt_id,
                host,
                port,
                kind: match kind {
                    hs::InsecureKind::Unencrypted => InsecureKind::Unencrypted,
                    hs::InsecureKind::NoPassword => InsecureKind::NoPassword,
                },
            },
            hs::SessionEvent::StartGuestPrompt { prompt_id, name } => {
                Self::StartGuestPrompt { prompt_id, name }
            }
            hs::SessionEvent::GuestStatus { state, uptime_secs } => Self::GuestStatus {
                state: state.into(),
                uptime_secs,
            },
            hs::SessionEvent::DesktopResized { width, height } => {
                Self::DesktopResized { width, height }
            }
            hs::SessionEvent::Cursor {
                width,
                height,
                hotspot_x,
                hotspot_y,
                rgba,
            } => Self::Cursor {
                width,
                height,
                hotspot_x,
                hotspot_y,
                rgba,
            },
            hs::SessionEvent::ClipboardEcho => Self::ClipboardEcho,
            hs::SessionEvent::ClipboardFiles { enabled } => Self::ClipboardFiles { enabled },
            hs::SessionEvent::RichClipboard { parts } => Self::RichClipboard { parts },
            hs::SessionEvent::Clipboard { text } => Self::Clipboard { text },
            hs::SessionEvent::Bell => Self::Bell,
            hs::SessionEvent::VideoSignal { online } => Self::VideoSignal { online },
            hs::SessionEvent::RemoteWindows { windows, active } => Self::RemoteWindows {
                windows: windows.into_iter().map(RemoteWindow::from).collect(),
                active,
            },
        }
    }
}

/// One open SSH session. Dropping it closes the connection.
#[derive(uniffi::Object)]
pub struct SshSession {
    handle: hs::SessionHandle,
}

#[uniffi::export]
impl SshSession {
    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        self.handle.next_event().await.into()
    }

    /// Keyboard input for the remote shell.
    pub fn send(&self, bytes: Vec<u8>) {
        self.handle.send(bytes);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.handle
            .resize(hs::TermSize::new(cols.into(), rows.into()));
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.handle.answer_trust(prompt_id, trust);
    }

    /// `None` cancels the prompt.
    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.handle.answer_credential(
            prompt_id,
            answer.map(|a| hs::CredentialAnswer {
                username: a.username,
                secret: Zeroizing::new(a.secret),
                save: a.save,
            }),
        );
    }

    /// `None` cancels the prompt.
    pub fn answer_kbd_interactive(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        self.handle.answer_kbd(prompt_id, answers);
    }

    /// Skips the wait before the next reconnect attempt.
    pub fn reconnect(&self) {
        self.handle.reconnect();
    }

    pub fn close(&self) {
        self.handle.close();
    }
}

/// The host that owns `endpoint`, if any.
pub(crate) fn host_of(tree: &Tree, endpoint: Uuid) -> Option<Uuid> {
    tree.iter()
        .find(|n| {
            n.as_host()
                .is_some_and(|h| h.endpoints.contains_key(&endpoint))
        })
        .map(|n| n.id)
}

/// None for an API token, which can't sign in to SSH.
fn saved_credential(c: &Credential) -> Option<hs::SavedCredential> {
    Some(hs::SavedCredential {
        name: c.name.clone(),
        username: c.username.clone(),
        secret: match &c.secret {
            CredentialSecret::Password { password } => {
                hs::SavedSecret::Password(Zeroizing::new(password.expose().to_owned()))
            }
            CredentialSecret::SshKey {
                private_key,
                passphrase,
            } => hs::SavedSecret::Key {
                private_key: Zeroizing::new(private_key.expose().to_owned()),
                passphrase: passphrase
                    .as_ref()
                    .map(|p| Zeroizing::new(p.expose().to_owned())),
            },
            CredentialSecret::ApiToken { .. } => return None,
        },
    })
}

/// A credential a prompt may update in place: one set on this host or
/// connection, never one inherited from a folder.
pub(crate) fn own_credential(origin: Origin, cred: CredRef) -> Option<Uuid> {
    match (cred, origin) {
        (CredRef::Saved(id), Origin::Own | Origin::Host) => Some(id),
        _ => None,
    }
}

/// Endpoint-only password saves leave the host and folder bindings intact.
pub(crate) fn endpoint_password_offer(
    eff: &EffectiveConnection,
    credentials: &Creds<'_>,
) -> SaveOffer {
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .filter(|_| eff.credential.origin == Origin::Own)
        .and_then(|id| credentials.get(&id));
    SaveOffer {
        can_save: true,
        replaces: is_password(own),
    }
}

pub(crate) fn is_password(c: Option<&Credential>) -> bool {
    matches!(
        c.map(|c| &c.secret),
        Some(CredentialSecret::Password { .. })
    )
}

pub(crate) fn is_token(c: Option<&Credential>) -> bool {
    matches!(
        c.map(|c| &c.secret),
        Some(CredentialSecret::ApiToken { .. })
    )
}

fn is_key(c: Option<&Credential>) -> bool {
    matches!(c.map(|c| &c.secret), Some(CredentialSecret::SshKey { .. }))
}

/// A live connection's effective settings and its trimmed address.
pub(crate) fn openable(
    tree: &Tree,
    host: Uuid,
    endpoint: Uuid,
) -> Result<(EffectiveConnection, String), HaloError> {
    if !tree.is_live(host) {
        return Err(HaloError::invalid("This connection is in the Trash."));
    }
    let eff = tree
        .resolve(host, endpoint)
        .map_err(|_| HaloError::not_found())?;
    let address = eff.address.value.trim().to_owned();
    if address.is_empty() {
        return Err(HaloError::new(
            ErrorKind::NoAddress,
            "This computer has no address.",
            false,
        ));
    }
    Ok((eff, address))
}

/// Resolves one SSH connection into a session target. Runs under the core lock.
fn resolve_target(
    tree: &Tree,
    credentials: &Creds<'_>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<SshTarget, HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let EffectiveSettings::Ssh(ssh) = &eff.settings else {
        return Err(HaloError::invalid("This isn't an SSH connection."));
    };
    let cred = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id),
        _ => None,
    };
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    Ok(SshTarget {
        host: address,
        port: eff.port.value,
        term: ssh.term_type.value.clone(),
        keepalive_secs: ssh.keepalive_secs.value,
        initial_command: ssh.initial_command.value.clone(),
        credential: cred.and_then(saved_credential).or_else(|| {
            credentials
                .overlay(host)
                .as_ref()
                .and_then(saved_credential)
        }),
        save_password: SaveOffer {
            can_save: true,
            replaces: is_password(own),
        },
        save_passphrase: SaveOffer {
            can_save: is_key(own),
            replaces: true,
        },
    })
}

/// The vault as one SSH session sees it.
struct CoreEnv {
    core: Weak<HaloCore>,
    host: Uuid,
    endpoint: Uuid,
}

impl CoreEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

pub(crate) fn env_error(e: HaloError) -> EnvError {
    match e.kind() {
        ErrorKind::Locked => EnvError::Locked,
        _ => EnvError::Other(e.to_string()),
    }
}

impl SshEnvironment for CoreEnv {
    fn resolve(&self) -> Result<SshTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_target(tree, creds, self.host, self.endpoint))
            .map_err(env_error)
    }

    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.find_known_host(host, port, now)
                    .map_err(HaloError::from_repo)
            })
            .map(|k| k.map(|k| k.fingerprint))
            .map_err(env_error)
    }

    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.trust_host(host, port, &key.key_type, &key.fingerprint, now)
                    .map(|_| ())
                    .map_err(HaloError::from_repo)
            })
            .map_err(env_error)
    }

    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = typed.clone();
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed(repo, tree, credentials, host, endpoint, false, typed, now)?;
                Ok((
                    (),
                    ChangeSet {
                        nodes: vec![host.to_string()],
                        credentials: true,
                        ..ChangeSet::default()
                    },
                ))
            })
            .map_err(env_error)
    }
}

/// Saves what the user typed:
/// - a password updates the host's (or connection's) own password credential,
///   or else becomes a new credential set on the host — or on the connection,
///   when the connection names its own credential setting;
/// - a key passphrase updates the host's or connection's own key credential.
///
/// A folder's credential is never changed. With `endpoint_only` (graphical
/// sessions) a host's credential is never changed either: the password updates
/// the connection's own password credential or becomes a new one on the
/// connection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_typed(
    repo: &mut halo_core_store::Repository,
    tree: &mut Tree,
    credentials: &mut std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
    endpoint_only: bool,
    typed: Typed,
    now: i64,
) -> Result<(), HaloError> {
    save_typed_as(
        repo,
        tree,
        credentials,
        host,
        endpoint,
        endpoint_only,
        typed,
        false,
        now,
    )
}

/// [`save_typed`], where `token` saves a typed password as an API token (the
/// user name is its id). An own credential is reused only when exclusive to
/// this connection; otherwise a new token is bound only to this endpoint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_typed_as(
    repo: &mut halo_core_store::Repository,
    tree: &mut Tree,
    credentials: &mut std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
    endpoint_only: bool,
    typed: Typed,
    token: bool,
    now: i64,
) -> Result<(), HaloError> {
    let eff = tree
        .resolve(host, endpoint)
        .map_err(|_| HaloError::not_found())?;
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .filter(|_| token || !endpoint_only || eff.credential.origin == Origin::Own);
    let mut existing = own
        .filter(|&id| !token || crate::credentials::exclusive_to(tree, id, host, endpoint))
        .and_then(|id| credentials.get(&id).cloned());
    match typed {
        Typed::Password { username, password } => {
            let secret = || {
                let text = SecretText::new(password.to_string());
                if token {
                    CredentialSecret::ApiToken { secret: text }
                } else {
                    CredentialSecret::Password { password: text }
                }
            };
            let reusable =
                |c: &&mut Credential| is_password(Some(c)) || (token && is_token(Some(c)));
            if let Some(c) = existing.as_mut().filter(reusable) {
                c.username = username;
                c.secret = secret();
                if token {
                    c.domain = None;
                }
                repo.save_credential(c, now).map_err(HaloError::from_repo)?;
                credentials.insert(c.id, c.clone());
                return Ok(());
            }
            let credential = Credential {
                id: Uuid::new_v4(),
                name: if username.is_empty() {
                    format!("Password for {}", eff.address.value.trim())
                } else {
                    format!("{username}@{}", eff.address.value.trim())
                },
                username,
                domain: None,
                secret: secret(),
            };
            repo.save_credential(&credential, now)
                .map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            let on_endpoint = token || endpoint_only || eff.credential.origin == Origin::Own;
            update_node(repo, tree, host, now, |n: &mut Node| {
                let h = n
                    .as_host_mut()
                    .ok_or_else(|| HaloError::invalid("Not a computer."))?;
                if on_endpoint {
                    if let Some(ep) = h.endpoints.get_mut(&endpoint) {
                        ep.credential = CredRef::Saved(id);
                    }
                } else {
                    h.credential = CredRef::Saved(id);
                }
                Ok(())
            })
        }
        Typed::KeyPassphrase(passphrase) => {
            if let Some(c) = existing.as_mut() {
                if let CredentialSecret::SshKey {
                    passphrase: stored, ..
                } = &mut c.secret
                {
                    *stored = Some(SecretText::new(passphrase.to_string()));
                    repo.save_credential(c, now).map_err(HaloError::from_repo)?;
                    credentials.insert(c.id, c.clone());
                }
            }
            Ok(())
        }
    }
}

#[uniffi::export]
impl HaloCore {
    /// Opens an SSH connection by its endpoint id. `cols`/`rows` are the
    /// terminal's size (0 for "not laid out yet": 80×24). The first event is
    /// `State { Connecting }`.
    pub fn open_ssh(
        self: Arc<Self>,
        endpoint_id: String,
        cols: u16,
        rows: u16,
    ) -> Result<Arc<SshSession>, HaloError> {
        let endpoint = parse_id(&endpoint_id)?;
        let host = self.read(|tree, creds| {
            let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
            resolve_target(tree, creds, host, endpoint)?;
            Ok(host)
        })?;
        let env = Arc::new(CoreEnv {
            core: Arc::downgrade(&self),
            host,
            endpoint,
        });
        let handle = self.session_manager()?.open(
            hs::SshDriver::new(env),
            hs::TermSize::new(cols.into(), rows.into()),
        );
        Ok(Arc::new(SshSession { handle }))
    }

    /// Call when reachability changes; `true` makes waiting reconnects retry now.
    pub fn network_changed(&self, available: bool) {
        if let Some(m) = self.started_session_manager() {
            m.network_changed(available);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn event_debug_only_reports_names_and_lengths() {
        use super::{ClipboardPart, SessionEvent};

        let output = SessionEvent::Output {
            bytes: b"secret".to_vec(),
        };
        let clipboard = SessionEvent::Clipboard {
            text: "private".into(),
        };
        let rich = SessionEvent::RichClipboard {
            parts: vec![ClipboardPart::File {
                name: "private.txt".into(),
                data: b"secret".to_vec(),
            }],
        };
        let notice = SessionEvent::Notice {
            message: "private.local".into(),
        };
        assert_eq!(format!("{output:?}"), "Output (6 bytes)");
        assert_eq!(format!("{clipboard:?}"), "Clipboard (7 bytes)");
        assert_eq!(format!("{rich:?}"), "RichClipboard (parts=1)");
        assert_eq!(format!("{notice:?}"), "Notice");
    }

    #[test]
    fn a_notice_converts_with_its_message() {
        let e: super::SessionEvent = super::hs::SessionEvent::Notice {
            message: "hi.".into(),
        }
        .into();
        assert!(matches!(e, super::SessionEvent::Notice { message } if message == "hi."));
    }

    #[test]
    fn the_guest_events_convert() {
        let off: super::SessionEvent =
            super::hs::SessionEvent::State(super::hs::SessionState::GuestOff).into();
        assert_eq!(
            off,
            super::SessionEvent::State {
                state: super::SessionState::GuestOff
            }
        );
        let status: super::SessionEvent = super::hs::SessionEvent::GuestStatus {
            state: super::hs::GuestPower::Paused,
            uptime_secs: 42,
        }
        .into();
        assert_eq!(
            status,
            super::SessionEvent::GuestStatus {
                state: super::GuestPower::Paused,
                uptime_secs: 42
            }
        );
        let start: super::SessionEvent = super::hs::SessionEvent::StartGuestPrompt {
            prompt_id: 7,
            name: "web-01".into(),
        }
        .into();
        assert!(matches!(
            start,
            super::SessionEvent::StartGuestPrompt { prompt_id: 7, name } if name == "web-01"
        ));
    }

    use halo_core_model::{Endpoint, Inheritable, Protocol, ProtocolSettings};
    use halo_ssh_testserver::{TestServer, TestUser};

    use super::*;
    use crate::halo_core::unlocked_test_core;

    fn password_credential(name: &str, user: &str, pw: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: user.into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(pw),
            },
        }
    }

    struct Fixture {
        host: Uuid,
        endpoint: Uuid,
    }

    /// Adds `credentials`, an optional folder with `folder_cred`, and a host at
    /// 127.0.0.1:`port` with one SSH connection using `host_cred`.
    fn add_host(
        core: &HaloCore,
        port: u16,
        protocol: Protocol,
        host_cred: CredRef,
        folder_cred: Option<CredRef>,
        credentials: Vec<Credential>,
    ) -> Fixture {
        core.write(move |repo, tree, creds, now| {
            for c in credentials {
                repo.save_credential(&c, now).unwrap();
                creds.insert(c.id, c);
            }
            let parent = folder_cred.map(|cred| {
                let mut folder = Node::new_folder("Prod", None, "a");
                folder.as_folder_mut().unwrap().defaults.credential = cred;
                repo.save_node(&folder, now).unwrap();
                let id = folder.id;
                tree.upsert(folder);
                id
            });
            let mut node = Node::new_host("test", parent, "b", "127.0.0.1");
            let host = node.as_host_mut().unwrap();
            host.credential = host_cred;
            let mut ep = Endpoint::new(ProtocolSettings::new_default(protocol));
            ep.port = Inheritable::Value(port);
            let endpoint = host.add_endpoint(ep);
            repo.save_node(&node, now).unwrap();
            let fixture = Fixture {
                host: node.id,
                endpoint,
            };
            tree.upsert(node);
            Ok((fixture, ChangeSet::default()))
        })
        .unwrap()
    }

    async fn next_non_output(s: &SshSession) -> SessionEvent {
        loop {
            match s.next_event().await {
                SessionEvent::Output { .. } => continue,
                other => return other,
            }
        }
    }

    async fn wait_for_output(s: &SshSession, needle: &str) -> String {
        let mut seen = String::new();
        while !seen.contains(needle) {
            match s.next_event().await {
                SessionEvent::Output { bytes } => seen.push_str(&String::from_utf8_lossy(&bytes)),
                SessionEvent::Closed { reason } => panic!("closed: {reason:?}"),
                _ => {}
            }
        }
        seen
    }

    fn state(state: SessionState) -> SessionEvent {
        SessionEvent::State { state }
    }

    fn host_credential(core: &HaloCore, host: Uuid) -> CredRef {
        core.read(|tree, _| Ok(tree.get(host).unwrap().as_host().unwrap().credential))
            .unwrap()
    }

    #[test]
    fn endpoint_password_offers_match_the_saved_binding() {
        use hs::{PiKvmEnvironment, RdpEnvironment};

        for (protocol, port) in [(Protocol::PiKvm, 443), (Protocol::Rdp, 3389)] {
            let (_d, core) = unlocked_test_core();
            let original = password_credential("host", "admin", "original");
            let id = original.id;
            let Fixture { host, endpoint } = add_host(
                &core,
                port,
                protocol,
                CredRef::Saved(id),
                None,
                vec![original],
            );
            let weak = Arc::downgrade(&core);
            let password = Zeroizing::new("updated".to_owned());
            match protocol {
                Protocol::PiKvm => {
                    let env = crate::pikvm::PiKvmEnv {
                        core: weak,
                        host,
                        endpoint,
                    };
                    let offer = env.resolve().unwrap().save;
                    assert!(offer.can_save && !offer.replaces);
                    env.save_typed(&hs::PiKvmCredential {
                        username: "admin".into(),
                        password,
                    })
                    .unwrap();
                    assert!(env.resolve().unwrap().save.replaces);
                }
                Protocol::Rdp => {
                    let env = crate::rdp::RdpEnv {
                        core: weak,
                        host,
                        endpoint,
                        phone: false,
                    };
                    let offer = env.resolve().unwrap().save;
                    assert!(offer.can_save && !offer.replaces);
                    env.save_typed(&hs::RdpCredential::new("admin", "", password))
                        .unwrap();
                    assert!(env.resolve().unwrap().save.replaces);
                }
                _ => unreachable!(),
            }
            assert_eq!(host_credential(&core, host), CredRef::Saved(id));
            core.read(|tree, creds| {
                let binding = tree.resolve(host, endpoint).unwrap().credential;
                assert_eq!(binding.origin, Origin::Own);
                let CredRef::Saved(saved) = binding.value else {
                    panic!("missing endpoint password")
                };
                assert_ne!(saved, id);
                for (key, expected) in [(id, "original"), (saved, "updated")] {
                    let CredentialSecret::Password { password } = &creds[&key].secret else {
                        panic!("expected password")
                    };
                    assert_eq!(password.expose(), expected);
                }
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn open_ssh_checks_the_connection_first() {
        let (_d, core) = unlocked_test_core();
        let missing = core.clone().open_ssh(Uuid::new_v4().to_string(), 80, 24);
        assert_eq!(missing.err().unwrap().kind(), ErrorKind::NotFound);

        let rdp = add_host(&core, 3389, Protocol::Rdp, CredRef::Prompt, None, vec![]);
        let err = core
            .clone()
            .open_ssh(rdp.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);

        let ssh = add_host(&core, 22, Protocol::Ssh, CredRef::Prompt, None, vec![]);
        core.write(|repo, tree, _, now| {
            update_node(repo, tree, ssh.host, now, |n| {
                n.as_host_mut().unwrap().address = "  ".into();
                Ok(())
            })?;
            Ok(((), ChangeSet::default()))
        })
        .unwrap();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::NoAddress);

        core.trash_nodes(vec![ssh.host.to_string()]).unwrap();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);

        core.lock();
        let err = core
            .clone()
            .open_ssh(ssh.endpoint.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Locked);
    }

    #[tokio::test]
    async fn a_saved_password_connects_and_the_host_key_is_remembered() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let cred = password_credential("alice", "alice", "pw");
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Saved(cred.id),
            None,
            vec![cred],
        );

        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 100, 30)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        let SessionEvent::TrustPrompt {
            prompt_id, kind, ..
        } = s.next_event().await
        else {
            panic!("expected a trust prompt");
        };
        assert_eq!(kind, TrustKind::New);
        s.answer_trust(prompt_id, true);
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
        wait_for_output(&s, "welcome").await;
        s.send(b"hi there\r".to_vec());
        wait_for_output(&s, "hi there").await;
        assert_eq!(server.log().sizes, vec![(100, 30)]);
        s.close();
        assert_eq!(
            next_non_output(&s).await,
            SessionEvent::Closed {
                reason: CloseReason::UserClosed
            }
        );

        // The key is now trusted: no prompt the second time.
        let s = core.clone().open_ssh(f.endpoint.to_string(), 0, 0).unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
        // The server answers the PTY request before it sends the welcome.
        wait_for_output(&s, "welcome").await;
        assert_eq!(server.log().sizes.last(), Some(&(80, 24)));
    }

    /// Connects with a known host key and answers one credential prompt.
    async fn sign_in_with_prompt(
        core: &Arc<HaloCore>,
        server: &TestServer,
        f: &Fixture,
        expect_replaces: bool,
        expect_reason: PromptReason,
    ) {
        core.with_repo(|repo, now| {
            repo.trust_host(
                "127.0.0.1",
                server.port(),
                "ssh-ed25519",
                &halo_proto_ssh::fingerprint(&server.host_key()),
                now,
            )
            .map(|_| ())
            .map_err(HaloError::from_repo)
        })
        .unwrap();
        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 80, 24)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        let SessionEvent::CredentialPrompt {
            prompt_id,
            reason,
            can_save,
            saving_replaces,
            ..
        } = s.next_event().await
        else {
            panic!("expected a credential prompt");
        };
        assert_eq!(reason, expect_reason);
        assert!(can_save);
        assert_eq!(saving_replaces, expect_replaces);
        s.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: "pw".into(),
                save: true,
            }),
        );
        assert_eq!(s.next_event().await, state(SessionState::Connected));
    }

    async fn connects_without_prompting(core: &Arc<HaloCore>, f: &Fixture) {
        let s = core
            .clone()
            .open_ssh(f.endpoint.to_string(), 80, 24)
            .unwrap();
        assert_eq!(s.next_event().await, state(SessionState::Connecting));
        assert_eq!(s.next_event().await, state(SessionState::Authenticating));
        assert_eq!(s.next_event().await, state(SessionState::Connected));
    }

    #[tokio::test]
    async fn saving_a_prompted_password_creates_a_credential_on_the_host() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Inherit,
            None,
            vec![],
        );
        sign_in_with_prompt(&core, &server, &f, false, PromptReason::Missing).await;

        let rows = core.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "alice@127.0.0.1");
        assert_eq!(rows[0].username, "alice");
        assert_eq!(
            host_credential(&core, f.host),
            CredRef::Saved(rows[0].id.parse().unwrap())
        );
        connects_without_prompting(&core, &f).await;
    }

    #[tokio::test]
    async fn saving_over_a_rejected_host_password_updates_it_in_place() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let old = password_credential("alice", "alice", "old");
        let old_id = old.id;
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Saved(old_id),
            None,
            vec![old],
        );
        sign_in_with_prompt(&core, &server, &f, true, PromptReason::Rejected).await;

        assert_eq!(core.credentials().unwrap().len(), 1);
        assert_eq!(host_credential(&core, f.host), CredRef::Saved(old_id));
        connects_without_prompting(&core, &f).await;
    }

    #[tokio::test]
    async fn a_folder_credential_is_never_overwritten() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (_d, core) = unlocked_test_core();
        let shared = password_credential("shared", "alice", "old");
        let shared_id = shared.id;
        let f = add_host(
            &core,
            server.port(),
            Protocol::Ssh,
            CredRef::Inherit,
            Some(CredRef::Saved(shared_id)),
            vec![shared],
        );
        sign_in_with_prompt(&core, &server, &f, false, PromptReason::Rejected).await;

        let stored = core.read(|_, creds| Ok(creds[&shared_id].clone())).unwrap();
        assert!(matches!(
            stored.secret,
            CredentialSecret::Password { ref password } if password.expose() == "old"
        ));
        let CredRef::Saved(new_id) = host_credential(&core, f.host) else {
            panic!("the host should now have its own credential");
        };
        assert_ne!(new_id, shared_id);
        connects_without_prompting(&core, &f).await;
    }
}

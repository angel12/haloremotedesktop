use std::fmt;

use zeroize::Zeroizing;

/// Terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: u32,
    pub rows: u32,
}

impl TermSize {
    pub const DEFAULT: TermSize = TermSize { cols: 80, rows: 24 };

    /// Zero sizes (a view that hasn't laid out yet) become 80×24.
    pub fn new(cols: u32, rows: u32) -> Self {
        if cols == 0 || rows == 0 {
            Self::DEFAULT
        } else {
            Self { cols, rows }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Authenticating,
    Connected,
    Reconnecting {
        attempt: u32,
        next_retry_secs: u32,
    },
    /// The remote machine is switched off (a Proxmox guest after Shut Down or
    /// Stop). The session doesn't retry; it waits for `Power(Start)` or Close.
    GuestOff,
}

/// What the user asks a remote machine's power to do (Proxmox). Mirrored here,
/// like [`CertificateKind`], so this crate's public types don't name a protocol crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Start,
    Reboot,
    Shutdown,
    Reset,
    Stop,
}

/// Whether a remote machine is running, as far as its host says (Proxmox).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestPower {
    Running,
    Stopped,
    Paused,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkKind {
    Dns,
    Refused,
    Timeout,
    Unreachable,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    Network(NetworkKind),
    /// The server refused the sign-in, with its reason when it gave one worth
    /// showing (one short, printable line).
    AuthFailed(Option<String>),
    TrustRejected,
    HostKeyChanged,
    Unsupported(String),
    /// The remote side ended the session: a shell exited, or Windows ended
    /// the session on purpose, with its reason for the user when known.
    RemoteClosed {
        exit_status: Option<u32>,
        message: Option<String>,
    },
    UserClosed,
    Internal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustKind {
    New,
    Changed { old_fingerprint: String },
}

/// A remote desktop size asked for, in pixels, with the remote's scale in
/// percent (RDP; VNC ignores it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteSize {
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
}

/// Whether a server certificate is new to Halo or replaces a pinned one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateKind {
    New,
    Changed {
        old_sha256: String,
        /// When the pinned certificate expires (or expired), Unix ms.
        old_not_after_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialPromptKind {
    UsernamePassword {
        username_hint: Option<String>,
    },
    KeyPassphrase {
        key_name: String,
    },
    /// A password with no user name (VNC). `max_len`: only that many bytes count.
    PasswordOnly {
        max_len: Option<u8>,
    },
    /// An API token for a hypervisor (Proxmox). `id_hint`: the token id, when one is known.
    ApiToken {
        id_hint: Option<String>,
    },
}

/// Why a connection needs the user's one-time approval before it goes ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InsecureKind {
    /// The protocol doesn't encrypt the session.
    Unencrypted,
    /// The server doesn't ask for a password.
    NoPassword,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// Input for a graphical session, in protocol-neutral terms.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    /// A USB HID usage (page 7).
    Key {
        usage: u32,
        down: bool,
    },
    /// Typed text (software keyboard, dictation, paste-as-keys).
    Text {
        text: String,
    },
    /// In framebuffer pixels.
    PointerMove {
        x: u32,
        y: u32,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    /// In points; positive `dy` scrolls down.
    Scroll {
        dx: f32,
        dy: f32,
    },
    /// Something asked of a RemoteApp window (RDP RemoteApp only).
    RemoteApp(RemoteAppCommand),
}

/// What the app can ask of a RemoteApp window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAppCommand {
    /// The window's local counterpart gained or lost focus.
    Activate {
        window_id: u32,
        active: bool,
    },
    Close {
        window_id: u32,
    },
    Minimize {
        window_id: u32,
    },
    Maximize {
        window_id: u32,
    },
    Restore {
        window_id: u32,
    },
}

/// One RemoteApp window to draw, in remote desktop pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWindow {
    pub id: u32,
    /// The window it belongs to, `0` for none (dialogs and menus have one).
    pub owner: u32,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Stays above other windows (`WS_EX_TOPMOST`).
    pub topmost: bool,
    /// A menu, tooltip or other captionless popup.
    pub transient: bool,
    pub minimized: bool,
}

pub use halo_proto_ssh::PromptReason;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbdQuestion {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    State(SessionState),
    Output(Vec<u8>),
    /// A reconnect succeeded: the shell is new. `at_ms` is Unix time.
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
    /// Asks whether to trust a server's TLS certificate (RDP); answered with
    /// `answer_trust`. Times are Unix ms.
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
    /// Asks to go ahead with an unencrypted or passwordless connection;
    /// answered with `answer_trust`.
    InsecurePrompt {
        prompt_id: u64,
        host: String,
        port: u16,
        kind: InsecureKind,
    },
    /// Asks whether to start a stopped guest before connecting to it (Proxmox);
    /// answered with `answer_trust`.
    StartGuestPrompt {
        prompt_id: u64,
        name: String,
    },
    /// The remote machine's power state, when it changes (Proxmox).
    GuestStatus {
        state: GuestPower,
        uptime_secs: u64,
    },
    /// The remote desktop has a new size (and the framebuffer a new epoch).
    DesktopResized {
        width: u32,
        height: u32,
    },
    /// The remote cursor's shape as straight RGBA; empty to hide it.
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
        parts: Vec<halo_proto_rdp::clipboard::ClipboardPart>,
    },
    Clipboard {
        text: String,
    },
    Bell,
    /// Whether the computer behind a KVM is sending video (GL.iNet / PiKVM). The
    /// app shows "No video from the computer" over the last picture while `online`
    /// is false.
    VideoSignal {
        online: bool,
    },
    Closed(CloseReason),
    /// A non-fatal message for the user, shown as a banner. Never contains secrets.
    Notice {
        message: String,
    },
    /// RemoteApp: the windows to draw now, bottom of the Z order first, and
    /// the one with focus. Replaces the previous list.
    RemoteWindows {
        windows: Vec<RemoteWindow>,
        active: Option<u32>,
    },
}

/// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
#[derive(Clone)]
pub struct CredentialAnswer {
    pub username: String,
    pub secret: Zeroizing<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_sizes_fall_back_to_80_by_24() {
        assert_eq!(TermSize::new(0, 0), TermSize::DEFAULT);
        assert_eq!(TermSize::new(120, 0), TermSize::DEFAULT);
        assert_eq!(
            TermSize::new(120, 40),
            TermSize {
                cols: 120,
                rows: 40
            }
        );
    }

    #[test]
    fn answers_hide_the_secret() {
        let a = CredentialAnswer {
            username: "alice".into(),
            secret: Zeroizing::new("hunter2".into()),
            save: true,
        };
        let text = format!("{a:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("alice"));
    }
}

use std::future::Future;
use std::sync::Arc;

use crate::events::{
    CloseReason, InputEvent, NetworkKind, PowerAction, RemoteSize, SessionEvent, TermSize,
};
use crate::prompts::Prompts;
use crate::queue::EventQueue;
use crate::ssh::EnvError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    Network(NetworkKind),
    /// With the server's reason, when it gave one worth showing.
    AuthFailed(Option<String>),
    TrustRejected,
    HostKeyChanged,
    Unsupported(String),
    /// The user cancelled a prompt.
    Cancelled,
    /// The remote machine is switched off (Proxmox), so a reconnect has
    /// nothing to connect to: the session waits for the user to start it.
    GuestOff,
    Internal(String),
}

impl ConnectError {
    /// Only network failures are retried while reconnecting.
    pub fn is_retryable(&self) -> bool {
        matches!(self, ConnectError::Network(_))
    }

    pub fn close_reason(self) -> CloseReason {
        match self {
            ConnectError::Network(kind) => CloseReason::Network(kind),
            ConnectError::AuthFailed(message) => CloseReason::AuthFailed(message),
            ConnectError::TrustRejected => CloseReason::TrustRejected,
            ConnectError::HostKeyChanged => CloseReason::HostKeyChanged,
            ConnectError::Unsupported(what) => CloseReason::Unsupported(what),
            ConnectError::Cancelled => CloseReason::UserClosed,
            // Only reached when the first connect finds the machine off;
            // later the session waits in `GuestOff` instead of closing.
            ConnectError::GuestOff => CloseReason::RemoteClosed {
                exit_status: None,
                message: Some("The guest is off.".into()),
            },
            ConnectError::Internal(what) => CloseReason::Internal(what),
        }
    }
}

/// Prefer the latest target, keeping the last successful resolution for
/// reconnects when the environment is unavailable.
pub(crate) fn resolved_target<T: Clone>(
    fresh: Result<T, EnvError>,
    cached: &mut Option<T>,
) -> Result<T, ConnectError> {
    match fresh {
        Ok(target) => {
            *cached = Some(target.clone());
            Ok(target)
        }
        Err(e) => cached
            .clone()
            .ok_or_else(|| ConnectError::Internal(e.to_string())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadEvent {
    Data(Vec<u8>),
    /// The remote end closed the session cleanly.
    Exited(Option<u32>),
    /// The remote desktop ended the session on purpose (signed out, someone
    /// else signed in): close without reconnecting, with the reason if known.
    Ended(Option<String>),
    /// The connection dropped.
    Lost,
    /// The connection ended for a reason a reconnect won't fix (malformed
    /// data, missing support): the session closes.
    Failed(ConnectError),
    /// Anything else for the UI (graphical sessions: size, cursor, clipboard, bell).
    Event(SessionEvent),
    /// The remote machine was switched off (Proxmox): don't reconnect, wait in
    /// the `GuestOff` state for the user to start it or close.
    GuestOff,
}

/// What a connect attempt may use.
pub struct ConnectCtx<'a> {
    pub prompts: &'a Arc<Prompts>,
    pub events: &'a EventQueue,
    pub size: TermSize,
    /// The last remote desktop size asked for, if any (graphical sessions).
    pub wanted: Option<RemoteSize>,
    /// True for automatic reconnects: never prompt for credentials, and stay in
    /// the `Reconnecting` state (no `Authenticating`).
    pub reconnect: bool,
    /// True when the user pressed Start in the off state: a driver starts a
    /// stopped machine without asking.
    pub start: bool,
}

/// One protocol. A driver is used by one session and may keep state between
/// attempts (for example what the user typed).
pub trait Driver: Send + 'static {
    type Reader: Reader;
    type Writer: Writer;

    /// One full attempt: connect, trust, sign in, open the shell.
    fn connect<'a>(
        &'a mut self,
        ctx: ConnectCtx<'a>,
    ) -> impl Future<Output = Result<(Self::Reader, Self::Writer), ConnectError>> + Send + 'a;
}

pub trait Reader: Send + 'static {
    /// Must be cancel-safe: dropping the future loses no data.
    fn next(&mut self) -> impl Future<Output = ReadEvent> + Send;
}

pub trait Writer: Send + 'static {
    fn write(&mut self, data: Vec<u8>) -> impl Future<Output = ()> + Send;
    fn resize(&mut self, size: TermSize) -> impl Future<Output = ()> + Send;
    fn close(&mut self) -> impl Future<Output = ()> + Send;

    /// Graphical sessions: keyboard and pointer input.
    fn input(&mut self, _event: InputEvent) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Graphical sessions: the local clipboard, sent to the remote.
    fn send_clipboard(&mut self, _text: String) -> impl Future<Output = ()> + Send {
        async {}
    }

    fn send_rich_clipboard(
        &mut self,
        _parts: Vec<halo_proto_rdp::clipboard::ClipboardPart>,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Graphical sessions: ask the remote desktop to take this size in pixels.
    fn request_size(&mut self, _size: RemoteSize) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Hypervisor sessions: power the remote machine on, off or around.
    fn power(&mut self, _action: PowerAction) -> impl Future<Output = ()> + Send {
        async {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_network_errors_are_retryable() {
        assert!(ConnectError::Network(NetworkKind::Refused).is_retryable());
        for e in [
            ConnectError::AuthFailed(None),
            ConnectError::TrustRejected,
            ConnectError::HostKeyChanged,
            ConnectError::Cancelled,
            ConnectError::Unsupported("x".into()),
            ConnectError::GuestOff,
            ConnectError::Internal("x".into()),
        ] {
            assert!(!e.is_retryable(), "{e:?}");
        }
    }

    #[test]
    fn a_cancelled_prompt_closes_as_user_closed() {
        assert_eq!(
            ConnectError::Cancelled.close_reason(),
            CloseReason::UserClosed
        );
        assert_eq!(
            ConnectError::Network(NetworkKind::Dns).close_reason(),
            CloseReason::Network(NetworkKind::Dns)
        );
    }

    #[test]
    fn a_guest_that_is_off_closes_as_a_remote_close_with_a_message() {
        assert_eq!(
            ConnectError::GuestOff.close_reason(),
            CloseReason::RemoteClosed {
                exit_status: None,
                message: Some("The guest is off.".into()),
            }
        );
    }
}

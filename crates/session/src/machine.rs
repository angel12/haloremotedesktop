use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CloseReason, InputEvent, NetworkKind, PowerAction, RemoteSize, SessionEvent, SessionState,
    TermSize,
};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

pub(crate) enum Command {
    Send(Vec<u8>),
    Resize(TermSize),
    Input(InputEvent),
    Clipboard(String),
    RichClipboard(Vec<halo_proto_rdp::clipboard::ClipboardPart>),
    RequestSize(RemoteSize),
    Power(PowerAction),
    /// Skip the current backoff wait.
    Reconnect,
    Close,
}

pub(crate) struct Shared {
    pub events: Arc<EventQueue>,
    pub prompts: Arc<Prompts>,
}

/// Delays between reconnect attempts; the last one repeats.
pub const BACKOFF_SECS: [u32; 6] = [1, 2, 4, 8, 16, 30];
/// No retry starts later than this after the connection was lost.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(300);

/// A reconnect that drops sooner than this after it was made never really
/// recovered: the reconnect that follows carries on the same backoff and
/// [`GIVE_UP_AFTER`] instead of starting over.
pub const STABLE_AFTER: Duration = Duration::from_secs(60);

/// This many reconnects in a row, each dropping within [`STABLE_AFTER`], end
/// the session. Every reconnect signs in again without asking, and behind
/// MFA each sign-in can be a prompt; a server that keeps dropping at once
/// (Windows on its lock screen) would otherwise lock the account.
pub const MAX_QUICK_DROPS: u32 = 2;

const QUICK_DROPS_MESSAGE: &str =
    "The connection kept dropping right after reconnecting, so Halo stopped trying.";

/// Waits before quietly retrying a first connect the network called
/// unreachable. macOS can refuse a connect to a LAN host at once ("no route
/// to host") for a moment, e.g. just after another connection to it closed;
/// a retry a moment later gets through. A host that stays unreachable still
/// fails within a few seconds.
pub const FIRST_CONNECT_RETRY_MS: [u64; 3] = [250, 750, 1500];

/// How long a polite close may take before the connection is just dropped.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn backoff_secs(attempt: u32) -> u32 {
    let i = (attempt.max(1) - 1) as usize;
    BACKOFF_SECS[i.min(BACKOFF_SECS.len() - 1)]
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

enum Step<D: Driver> {
    Ready(D::Reader, WriterTask),
    Failed(ConnectError),
    UserClosed,
}

enum End {
    Exited(Option<u32>),
    Ended(Option<String>),
    Lost,
    GuestOff,
    Failed(ConnectError),
    UserClosed,
}

enum WriteOp {
    Write(Vec<u8>),
    Resize(TermSize),
    Input(InputEvent),
    Clipboard(String),
    RichClipboard(Vec<halo_proto_rdp::clipboard::ClipboardPart>),
    RequestSize(RemoteSize),
    Power(PowerAction),
    Close,
}

/// Runs a connection's writer on its own task, in order. A write can wait on
/// flow control that only reading unblocks, so the session task never awaits
/// one. Dropping this drops the writer, which tears the connection down.
struct WriterTask {
    ops: halo_bounded_queue::Sender<WriteOp>,
    task: JoinHandle<()>,
}

impl WriterTask {
    fn spawn<W: Writer>(mut writer: W) -> Self {
        let (ops, mut rx) = halo_bounded_queue::channel(WriteOp::cost);
        let task = tokio::spawn(async move {
            while let Some(op) = rx.recv().await {
                match op {
                    WriteOp::Write(bytes) => writer.write(bytes).await,
                    WriteOp::Resize(size) => writer.resize(size).await,
                    WriteOp::Input(event) => writer.input(event).await,
                    WriteOp::Clipboard(text) => writer.send_clipboard(text).await,
                    WriteOp::RichClipboard(parts) => writer.send_rich_clipboard(parts).await,
                    WriteOp::RequestSize(size) => writer.request_size(size).await,
                    WriteOp::Power(action) => writer.power(action).await,
                    WriteOp::Close => return writer.close().await,
                }
            }
        });
        Self { ops, task }
    }

    fn send(&self, op: WriteOp) {
        // Overflow ends the connection instead of losing ordered input while it stays live.
        if self.ops.send(op).is_err() {
            self.task.abort();
        }
    }

    /// Closes politely after the queued input, or gives up after [`CLOSE_TIMEOUT`].
    async fn close(mut self) {
        self.send(WriteOp::Close);
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, &mut self.task).await;
    }
}

impl Drop for WriterTask {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Ctl<'a> {
    shared: &'a Shared,
    cmds: &'a mut halo_bounded_queue::Receiver<Command>,
    network: &'a mut watch::Receiver<u64>,
    size: TermSize,
    /// The last remote desktop size asked for; asked again after a reconnect.
    wanted: Option<RemoteSize>,
}

impl Ctl<'_> {
    /// A command while not connected: sizes are kept for the next connection;
    /// input, clipboard, power and Reconnect mean nothing yet.
    fn remember(&mut self, cmd: Command) {
        match cmd {
            Command::Resize(size) => self.size = size,
            Command::RequestSize(size) => self.wanted = Some(size),
            Command::Send(_)
            | Command::Input(_)
            | Command::Clipboard(_)
            | Command::RichClipboard(_)
            | Command::Power(_)
            | Command::Reconnect
            | Command::Close => {}
        }
    }
}

/// The session task: connect, relay, reconnect, until closed.
pub(crate) async fn run<D: Driver>(
    mut driver: D,
    shared: Arc<Shared>,
    mut cmds: halo_bounded_queue::Receiver<Command>,
    mut network: watch::Receiver<u64>,
    size: TermSize,
) {
    let mut ctl = Ctl {
        shared: &shared,
        cmds: &mut cmds,
        network: &mut network,
        size,
        wanted: None,
    };
    let events = &shared.events;
    events.push(SessionEvent::State(SessionState::Connecting));
    let (mut reader, mut writer) = match first_connect(&mut driver, &mut ctl).await {
        Step::Ready(r, w) => (r, w),
        Step::Failed(e) => {
            events.close(e.close_reason());
            return;
        }
        Step::UserClosed => {
            events.close(CloseReason::UserClosed);
            return;
        }
    };
    events.push(SessionEvent::State(SessionState::Connected));
    // Only automatic reconnects count: they sign in without asking.
    let mut reconnected_at: Option<Instant> = None;
    let mut quick_drops = 0;
    let mut episode = Episode::new();
    loop {
        let step = match pump(&mut reader, &writer, &mut ctl).await {
            End::UserClosed => {
                writer.close().await;
                events.close(CloseReason::UserClosed);
                return;
            }
            End::Exited(exit_status) => {
                events.close(CloseReason::RemoteClosed {
                    exit_status,
                    message: None,
                });
                return;
            }
            End::Ended(message) => {
                events.close(CloseReason::RemoteClosed {
                    exit_status: None,
                    message,
                });
                return;
            }
            // Drop the old connection's pending input now.
            End::Lost => {
                drop(writer);
                if reconnected_at.is_some_and(|at| at.elapsed() < STABLE_AFTER) {
                    quick_drops += 1;
                } else {
                    quick_drops = 0;
                    episode = Episode::new();
                }
                if quick_drops >= MAX_QUICK_DROPS {
                    events.close(CloseReason::RemoteClosed {
                        exit_status: None,
                        message: Some(QUICK_DROPS_MESSAGE.into()),
                    });
                    return;
                }
                reconnect(&mut driver, &mut ctl, &mut episode).await
            }
            End::GuestOff => {
                drop(writer);
                Step::Failed(ConnectError::GuestOff)
            }
            End::Failed(e) => {
                events.close(e.close_reason());
                return;
            }
        };
        // A machine found off, by its reader or by a reconnect, isn't retried.
        let step = match step {
            Step::Failed(ConnectError::GuestOff) => {
                let started = guest_off(&mut driver, &mut ctl).await;
                // Manual Start has the same retry budget as an initial connection.
                reconnected_at = None;
                quick_drops = 0;
                episode = Episode::new();
                started
            }
            other => {
                reconnected_at = Some(Instant::now());
                other
            }
        };
        match step {
            Step::Ready(r, w) => {
                (reader, writer) = (r, w);
                events.push(SessionEvent::Reconnected { at_ms: now_ms() });
                events.push(SessionEvent::State(SessionState::Connected));
            }
            Step::Failed(e) => {
                events.close(e.close_reason());
                return;
            }
            Step::UserClosed => {
                events.close(CloseReason::UserClosed);
                return;
            }
        }
    }
}

/// The first attempt, retried quietly after [`FIRST_CONNECT_RETRY_MS`] while
/// the network calls the host unreachable. Any other failure ends it at once.
async fn first_connect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
    let mut waits = FIRST_CONNECT_RETRY_MS.iter();
    loop {
        let step = connect_once(driver, ctl, false, false).await;
        let wait = match (&step, waits.next()) {
            (Step::Failed(ConnectError::Network(NetworkKind::Unreachable)), Some(&ms)) => ms,
            _ => return step,
        };
        let sleep = tokio::time::sleep(Duration::from_millis(wait));
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(Command::Reconnect) => break,
                    Some(cmd) => ctl.remember(cmd),
                },
            }
        }
    }
}

/// One attempt, while still obeying Close and remembering Resize.
async fn connect_once<D: Driver>(
    driver: &mut D,
    ctl: &mut Ctl<'_>,
    reconnect: bool,
    start: bool,
) -> Step<D> {
    let used = ctl.size;
    let result = {
        let attempt = driver.connect(ConnectCtx {
            prompts: &ctl.shared.prompts,
            events: &ctl.shared.events,
            size: used,
            wanted: ctl.wanted,
            reconnect,
            start,
        });
        tokio::pin!(attempt);
        loop {
            tokio::select! {
                r = &mut attempt => break r,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(cmd) => ctl.remember(cmd),
                },
            }
        }
    };
    match result {
        Ok((reader, writer)) => {
            let writer = WriterTask::spawn(writer);
            if ctl.size != used {
                writer.send(WriteOp::Resize(ctl.size));
            }
            if let Some(size) = ctl.wanted {
                writer.send(WriteOp::RequestSize(size));
            }
            Step::Ready(reader, writer)
        }
        Err(e) => Step::Failed(e),
    }
}

/// Relays output and input until the connection ends or the user closes.
async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>) -> End {
    loop {
        if writer.ops.is_failed() {
            ctl.shared.events.close(CloseReason::Internal(
                "The session input backlog exceeded its limit.".into(),
            ));
            return End::UserClosed;
        }
        let room = ctl.shared.events.has_room();
        tokio::select! {
            event = reader.next(), if room => match event {
                ReadEvent::Data(bytes) => ctl.shared.events.push_output(&bytes),
                ReadEvent::Exited(status) => return End::Exited(status),
                ReadEvent::Ended(message) => return End::Ended(message),
                ReadEvent::Lost => return End::Lost,
                ReadEvent::GuestOff => return End::GuestOff,
                ReadEvent::Failed(e) => return End::Failed(e),
                ReadEvent::Event(e) => ctl.shared.events.push(e),
            },
            _ = ctl.shared.events.wait_for_room(), if !room => {}
            cmd = ctl.cmds.recv() => match cmd {
                None | Some(Command::Close) => return End::UserClosed,
                Some(Command::Send(bytes)) => writer.send(WriteOp::Write(bytes)),
                Some(Command::Resize(size)) => {
                    ctl.size = size;
                    writer.send(WriteOp::Resize(size));
                }
                Some(Command::Input(event)) => writer.send(WriteOp::Input(event)),
                Some(Command::Clipboard(text)) => writer.send(WriteOp::Clipboard(text)),
                Some(Command::RichClipboard(parts))=>writer.send(WriteOp::RichClipboard(parts)),
                Some(Command::RequestSize(size)) => {
                    ctl.wanted = Some(size);
                    writer.send(WriteOp::RequestSize(size));
                }
                Some(Command::Power(action)) => writer.send(WriteOp::Power(action)),
                Some(Command::Reconnect) => {}
            },
        }
    }
}

/// The machine is off: waits, without retrying, for Close or `Power(Start)`.
/// Start connects as a reconnect would, but starts the machine without
/// asking; a failure becomes a notice and the wait goes on.
async fn guest_off<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
    ctl.shared
        .events
        .push(SessionEvent::State(SessionState::GuestOff));
    loop {
        match ctl.cmds.recv().await {
            None | Some(Command::Close) => return Step::UserClosed,
            Some(Command::Power(PowerAction::Start)) => {
                ctl.shared
                    .events
                    .push(SessionEvent::State(SessionState::Connecting));
                match connect_once(driver, ctl, true, true).await {
                    Step::Failed(e) => {
                        ctl.shared.events.push(SessionEvent::Notice {
                            message: failure_message(&e),
                        });
                        // Back to the off screen, which Connecting replaced.
                        ctl.shared
                            .events
                            .push(SessionEvent::State(SessionState::GuestOff));
                    }
                    other => return other,
                }
            }
            Some(cmd) => ctl.remember(cmd),
        }
    }
}

/// What a failed start says, for the banner. Never contains secrets.
fn failure_message(e: &ConnectError) -> String {
    match e {
        ConnectError::Network(NetworkKind::Dns) => "The server's name couldn't be found.".into(),
        ConnectError::Network(NetworkKind::Refused) => "The server refused the connection.".into(),
        ConnectError::Network(NetworkKind::Timeout) => "The server didn't answer in time.".into(),
        ConnectError::Network(NetworkKind::Unreachable) => "The server can't be reached.".into(),
        ConnectError::Network(NetworkKind::Lost) => "The connection was lost.".into(),
        ConnectError::AuthFailed(Some(message)) => message.clone(),
        ConnectError::AuthFailed(None) => "The server refused the sign-in.".into(),
        ConnectError::TrustRejected => "The server wasn't trusted.".into(),
        ConnectError::HostKeyChanged => "The server's identity changed.".into(),
        ConnectError::Unsupported(what) | ConnectError::Internal(what) => what.clone(),
        ConnectError::Cancelled => "Starting was cancelled.".into(),
        ConnectError::GuestOff => "The guest is still off.".into(),
    }
}

/// One stretch of reconnecting: from the loss until a connection stays up
/// for [`STABLE_AFTER`]. Quick drops in between keep adding to it.
struct Episode {
    lost_at: Instant,
    attempt: u32,
}

impl Episode {
    fn new() -> Self {
        Self {
            lost_at: Instant::now(),
            attempt: 0,
        }
    }
}

/// Retries with backoff until connected, a non-network failure, Close, or
/// [`GIVE_UP_AFTER`] since the episode began.
async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, episode: &mut Episode) -> Step<D> {
    loop {
        episode.attempt += 1;
        let attempt = episode.attempt;
        let delay = backoff_secs(attempt);
        if episode.lost_at.elapsed() + Duration::from_secs(delay.into()) > GIVE_UP_AFTER {
            return Step::Failed(ConnectError::Network(NetworkKind::Lost));
        }
        // Mark the network seen before announcing the wait, so a change the UI
        // reports after seeing this event always cuts the wait short.
        ctl.network.borrow_and_update();
        ctl.shared
            .events
            .push(SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs: delay,
            }));
        let wait = tokio::time::sleep(Duration::from_secs(delay.into()));
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                Ok(()) = ctl.network.changed() => break,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(Command::Reconnect) => break,
                    Some(cmd) => ctl.remember(cmd),
                },
            }
        }
        match connect_once(driver, ctl, true, false).await {
            Step::Failed(e) if e.is_retryable() => continue,
            other => return other,
        }
    }
}

impl Command {
    pub(crate) fn cost(&self) -> usize {
        match self {
            Self::Send(b) => b.capacity(),
            Self::RichClipboard(parts) => halo_proto_rdp::clipboard::cost(parts),
            Self::Clipboard(t) | Self::Input(InputEvent::Text { text: t }) => t.capacity(),
            _ => 0,
        }
    }
}
impl WriteOp {
    fn cost(&self) -> usize {
        match self {
            Self::Write(b) => b.capacity(),
            Self::RichClipboard(parts) => halo_proto_rdp::clipboard::cost(parts),
            Self::Clipboard(t) | Self::Input(InputEvent::Text { text: t }) => t.capacity(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_then_holds_at_30() {
        let delays: Vec<u32> = (1..=8).map(backoff_secs).collect();
        assert_eq!(delays, vec![1, 2, 4, 8, 16, 30, 30, 30]);
    }
}

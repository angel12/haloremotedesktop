use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{CloseReason, NetworkKind, SessionEvent, SessionState, TermSize};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

pub(crate) enum Command {
    Send(Vec<u8>),
    Resize(TermSize),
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
    Lost,
    UserClosed,
}

enum WriteOp {
    Write(Vec<u8>),
    Resize(TermSize),
    Close,
}

/// Runs a connection's writer on its own task, in order. A write can wait on
/// flow control that only reading unblocks, so the session task never awaits
/// one. Dropping this drops the writer, which tears the connection down.
struct WriterTask {
    ops: mpsc::UnboundedSender<WriteOp>,
    task: JoinHandle<()>,
}

impl WriterTask {
    fn spawn<W: Writer>(mut writer: W) -> Self {
        let (ops, mut rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            while let Some(op) = rx.recv().await {
                match op {
                    WriteOp::Write(bytes) => writer.write(bytes).await,
                    WriteOp::Resize(size) => writer.resize(size).await,
                    WriteOp::Close => return writer.close().await,
                }
            }
        });
        Self { ops, task }
    }

    fn send(&self, op: WriteOp) {
        // Fails only once the task has ended, when the connection is gone.
        let _ = self.ops.send(op);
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
    cmds: &'a mut mpsc::UnboundedReceiver<Command>,
    network: &'a mut watch::Receiver<u64>,
    size: TermSize,
}

/// The session task: connect, relay, reconnect, until closed.
pub(crate) async fn run<D: Driver>(
    mut driver: D,
    shared: Arc<Shared>,
    mut cmds: mpsc::UnboundedReceiver<Command>,
    mut network: watch::Receiver<u64>,
    size: TermSize,
) {
    let mut ctl = Ctl {
        shared: &shared,
        cmds: &mut cmds,
        network: &mut network,
        size,
    };
    let events = &shared.events;
    events.push(SessionEvent::State(SessionState::Connecting));
    let (mut reader, mut writer) = match connect_once(&mut driver, &mut ctl, false).await {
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
    loop {
        match pump(&mut reader, &writer, &mut ctl).await {
            End::UserClosed => {
                writer.close().await;
                events.close(CloseReason::UserClosed);
                return;
            }
            End::Exited(exit_status) => {
                events.close(CloseReason::RemoteClosed { exit_status });
                return;
            }
            // Drop the old connection's pending input now.
            End::Lost => drop(writer),
        }
        match reconnect(&mut driver, &mut ctl).await {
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

/// One attempt, while still obeying Close and remembering Resize.
async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: bool) -> Step<D> {
    let used = ctl.size;
    let result = {
        let attempt = driver.connect(ConnectCtx {
            prompts: &ctl.shared.prompts,
            events: &ctl.shared.events,
            size: used,
            reconnect,
        });
        tokio::pin!(attempt);
        loop {
            tokio::select! {
                r = &mut attempt => break r,
                cmd = ctl.cmds.recv() => match cmd {
                    None | Some(Command::Close) => return Step::UserClosed,
                    Some(Command::Resize(size)) => ctl.size = size,
                    Some(Command::Send(_) | Command::Reconnect) => {}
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
            Step::Ready(reader, writer)
        }
        Err(e) => Step::Failed(e),
    }
}

/// Relays output and input until the connection ends or the user closes.
async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>) -> End {
    loop {
        let room = ctl.shared.events.has_room();
        tokio::select! {
            event = reader.next(), if room => match event {
                ReadEvent::Data(bytes) => ctl.shared.events.push_output(&bytes),
                ReadEvent::Exited(status) => return End::Exited(status),
                ReadEvent::Lost => return End::Lost,
            },
            _ = ctl.shared.events.wait_for_room(), if !room => {}
            cmd = ctl.cmds.recv() => match cmd {
                None | Some(Command::Close) => return End::UserClosed,
                Some(Command::Send(bytes)) => writer.send(WriteOp::Write(bytes)),
                Some(Command::Resize(size)) => {
                    ctl.size = size;
                    writer.send(WriteOp::Resize(size));
                }
                Some(Command::Reconnect) => {}
            },
        }
    }
}

/// Retries with backoff until connected, a non-network failure, Close, or
/// [`GIVE_UP_AFTER`].
async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
    let lost_at = Instant::now();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let delay = backoff_secs(attempt);
        if lost_at.elapsed() + Duration::from_secs(delay.into()) > GIVE_UP_AFTER {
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
                    Some(Command::Resize(size)) => ctl.size = size,
                    Some(Command::Send(_)) => {}
                },
            }
        }
        match connect_once(driver, ctl, true).await {
            Step::Failed(e) if e.is_retryable() => continue,
            other => return other,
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

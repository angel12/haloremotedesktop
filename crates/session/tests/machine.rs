//! The session state machine, driven by a scripted fake protocol on a paused clock.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_session::{
    CloseReason, ConnectCtx, ConnectError, Driver, InputEvent, MouseButton, NetworkKind,
    PowerAction, ReadEvent, Reader, RemoteSize, SessionEvent, SessionHandle, SessionManager,
    SessionState, TermSize, TrustKind, TrustRequest, Writer,
};
use tokio::sync::{mpsc, Notify};
use tokio::time::{timeout, Instant};

#[derive(Debug, Clone)]
enum Attempt {
    Ok,
    Fail(ConnectError),
    /// Ask a trust prompt; connect if trusted, else TrustRejected.
    AskTrust,
    Panic,
}

#[derive(Default)]
struct World {
    script: Mutex<VecDeque<Attempt>>,
    log: Mutex<Vec<String>>,
    /// Feeds the reader of each successful connection, newest last.
    feeds: Mutex<Vec<mpsc::UnboundedSender<ReadEvent>>>,
    taken: AtomicUsize,
    /// While set, writes hang like a write waiting on flow control.
    stall_writes: AtomicBool,
    unstall: Notify,
    writers_dropped: AtomicUsize,
}

impl World {
    fn new(script: &[Attempt]) -> Arc<Self> {
        let w = Arc::new(Self::default());
        w.script.lock().unwrap().extend(script.iter().cloned());
        w
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn feed(&self, event: ReadEvent) {
        let feeds = self.feeds.lock().unwrap();
        let _ = feeds.last().expect("no connection yet").send(event);
    }

    fn stall_writes(&self, stall: bool) {
        self.stall_writes.store(stall, Ordering::SeqCst);
        if !stall {
            self.unstall.notify_waiters();
        }
    }

    fn connects(&self) -> usize {
        self.log()
            .iter()
            .filter(|l| l.starts_with("connect"))
            .count()
    }
}

struct Fake(Arc<World>);
struct FakeReader(mpsc::UnboundedReceiver<ReadEvent>, Arc<World>);
struct FakeWriter(Arc<World>);

impl Driver for Fake {
    type Reader = FakeReader;
    type Writer = FakeWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(FakeReader, FakeWriter), ConnectError> {
        let w = self.0.clone();
        let wanted = ctx.wanted.map_or(String::new(), |s| {
            format!(" wanted={}x{}@{}", s.width, s.height, s.scale_percent)
        });
        let start = if ctx.start { " start=true" } else { "" };
        w.log.lock().unwrap().push(format!(
            "connect {}x{} reconnect={}{wanted}{start}",
            ctx.size.cols, ctx.size.rows, ctx.reconnect
        ));
        // An empty script keeps failing, like an unreachable server.
        let next = w
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Attempt::Fail(ConnectError::Network(NetworkKind::Refused)));
        match next {
            Attempt::Fail(e) => return Err(e),
            Attempt::Panic => panic!("driver bug"),
            Attempt::AskTrust => {
                let trusted = ctx
                    .prompts
                    .trust(TrustRequest {
                        host: "db01".into(),
                        port: 22,
                        key_type: "ssh-ed25519".into(),
                        fingerprint: "SHA256:abc".into(),
                        kind: TrustKind::New,
                    })
                    .await;
                if !trusted {
                    return Err(ConnectError::TrustRejected);
                }
            }
            Attempt::Ok => {}
        }
        let (tx, rx) = mpsc::unbounded_channel();
        w.feeds.lock().unwrap().push(tx);
        Ok((FakeReader(rx, w.clone()), FakeWriter(w)))
    }
}

impl Reader for FakeReader {
    async fn next(&mut self) -> ReadEvent {
        let event = self.0.recv().await.unwrap_or(ReadEvent::Lost);
        self.1.taken.fetch_add(1, Ordering::SeqCst);
        event
    }
}

impl Writer for FakeWriter {
    async fn write(&mut self, data: Vec<u8>) {
        loop {
            let unstalled = self.0.unstall.notified();
            if !self.0.stall_writes.load(Ordering::SeqCst) {
                break;
            }
            unstalled.await;
        }
        self.0
            .log
            .lock()
            .unwrap()
            .push(format!("write {}", String::from_utf8_lossy(&data)));
    }

    async fn resize(&mut self, size: TermSize) {
        self.0
            .log
            .lock()
            .unwrap()
            .push(format!("resize {}x{}", size.cols, size.rows));
    }

    async fn close(&mut self) {
        self.0.log.lock().unwrap().push("close".into());
    }

    async fn input(&mut self, event: InputEvent) {
        self.0.log.lock().unwrap().push(format!("input {event:?}"));
    }

    async fn send_clipboard(&mut self, text: String) {
        self.0.log.lock().unwrap().push(format!("clipboard {text}"));
    }

    async fn request_size(&mut self, size: RemoteSize) {
        self.0.log.lock().unwrap().push(format!(
            "size {}x{}@{}",
            size.width, size.height, size.scale_percent
        ));
    }

    async fn power(&mut self, action: PowerAction) {
        self.0.log.lock().unwrap().push(format!("power {action:?}"));
    }
}

impl Drop for FakeWriter {
    fn drop(&mut self) {
        self.0.writers_dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn open(m: &SessionManager, world: &Arc<World>) -> SessionHandle {
    m.open(Fake(world.clone()), TermSize::DEFAULT)
}

fn connected() -> SessionEvent {
    SessionEvent::State(SessionState::Connected)
}

fn connecting() -> SessionEvent {
    SessionEvent::State(SessionState::Connecting)
}

/// Skips output and prompts; returns the next state or close event.
async fn next_state(h: &SessionHandle) -> SessionEvent {
    loop {
        match h.next_event().await {
            e @ (SessionEvent::State(_)
            | SessionEvent::Closed(_)
            | SessionEvent::Reconnected { .. }) => return e,
            _ => continue,
        }
    }
}

/// Lets the session task run (time is paused, so this costs nothing).
async fn settle() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

#[tokio::test(start_paused = true)]
async fn relays_output_input_and_resize_then_closes() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert_eq!(h.next_event().await, connected());

    world.feed(ReadEvent::Data(b"hi".to_vec()));
    assert_eq!(h.next_event().await, SessionEvent::Output(b"hi".to_vec()));
    h.send(b"ls\r".to_vec());
    h.resize(TermSize::new(120, 40));
    h.close();
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(
        world.log(),
        vec![
            "connect 80x24 reconnect=false",
            "write ls\r",
            "resize 120x40",
            "close"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_failure_closes_without_retrying() {
    let m = manager();
    let world = World::new(&[Attempt::Fail(ConnectError::Network(NetworkKind::Refused))]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Refused))
    );
    settle().await;
    assert_eq!(world.connects(), 1);
}

/// macOS can refuse a connect to a LAN host at once ("no route to host")
/// for a moment, e.g. just after closing another connection to it.
#[tokio::test(start_paused = true)]
async fn a_first_unreachable_is_retried_quietly_before_failing() {
    let unreachable = || Attempt::Fail(ConnectError::Network(NetworkKind::Unreachable));
    let m = manager();
    let world = World::new(&[unreachable(), unreachable(), Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    assert_eq!(world.connects(), 3);
    assert!(world.log().iter().all(|l| !l.contains("reconnect=true")));

    // Still unreachable after the quick retries: fails as before, within seconds.
    let world = World::new(&vec![unreachable(); 10]);
    let started = Instant::now();
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Unreachable))
    );
    assert_eq!(
        world.connects(),
        1 + halo_session::FIRST_CONNECT_RETRY_MS.len()
    );
    assert!(started.elapsed() < Duration::from_secs(5));

    // Close during the wait ends it at once.
    let world = World::new(&vec![unreachable(); 10]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    settle().await;
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(world.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_remote_desktop_ending_the_session_closes_with_its_reason() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Ended(Some("You signed out of Windows.".into())));
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::RemoteClosed {
            exit_status: None,
            message: Some("You signed out of Windows.".into()),
        })
    );
    settle().await;
    assert_eq!(world.connects(), 1, "no reconnect");
}

#[tokio::test(start_paused = true)]
async fn a_clean_remote_exit_does_not_reconnect() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Exited(Some(3)));
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::RemoteClosed {
            exit_status: Some(3),
            message: None,
        })
    );
    settle().await;
    assert_eq!(world.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_read_closes_without_reconnecting() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Failed(ConnectError::Internal(
        "encoding 99".into(),
    )));
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::Internal("encoding 99".into()))
    );
    settle().await;
    assert_eq!(world.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn backs_off_then_gives_up_after_five_minutes() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    let lost_at = Instant::now();
    world.feed(ReadEvent::Lost);

    let mut delays = Vec::new();
    let end = loop {
        match next_state(&h).await {
            SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs,
            }) => {
                assert_eq!(attempt as usize, delays.len() + 1);
                delays.push(next_retry_secs);
            }
            other => break other,
        }
    };
    assert_eq!(delays, vec![1, 2, 4, 8, 16, 30, 30, 30, 30, 30, 30, 30, 30]);
    assert_eq!(
        end,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Lost))
    );
    assert_eq!(lost_at.elapsed().as_secs(), 271);
    assert!(world
        .log()
        .iter()
        .skip(1)
        .all(|l| l == "connect 80x24 reconnect=true"));
}

/// Waits out the reconnect that follows a loss and returns its attempt and
/// delay, once the session is connected again.
async fn reconnects(h: &SessionHandle) -> (u32, u32) {
    let SessionEvent::State(SessionState::Reconnecting {
        attempt,
        next_retry_secs,
    }) = next_state(h).await
    else {
        panic!("expected Reconnecting");
    };
    assert!(matches!(
        next_state(h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(h).await, connected());
    (attempt, next_retry_secs)
}

/// A server that drops every connection right after it is made (Windows on
/// its lock screen behind MFA) must not be signed in to again and again:
/// each silent sign-in can be an MFA prompt, and enough of them lock the
/// account. The backoff keeps growing across such drops, and the second one
/// in a row ends the session.
#[tokio::test(start_paused = true)]
async fn connections_that_keep_dropping_at_once_stop_reconnecting() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok, Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    tokio::time::sleep(Duration::from_secs(600)).await;
    world.feed(ReadEvent::Lost);
    assert_eq!(reconnects(&h).await, (1, 1));
    world.feed(ReadEvent::Lost);
    assert_eq!(reconnects(&h).await, (2, 2));
    world.feed(ReadEvent::Lost);
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::RemoteClosed {
            exit_status: None,
            message: Some(
                "The connection kept dropping right after reconnecting, so Halo stopped trying."
                    .into()
            ),
        })
    );
    assert_eq!(world.connects(), 3);
}

/// A reconnect that stays up a while counts as recovered: the next loss
/// starts a fresh backoff, however many times that happens.
#[tokio::test(start_paused = true)]
async fn a_reconnect_that_stays_up_starts_over_on_the_next_loss() {
    let m = manager();
    let world = World::new(&vec![Attempt::Ok; 6]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(61)).await;
        world.feed(ReadEvent::Lost);
        assert_eq!(reconnects(&h).await, (1, 1));
    }
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_announces_itself() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::Network(NetworkKind::Timeout)),
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    for (attempt, secs) in [(1, 1), (2, 2)] {
        assert_eq!(
            next_state(&h).await,
            SessionEvent::State(SessionState::Reconnecting {
                attempt,
                next_retry_secs: secs
            })
        );
    }
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Data(b"again".to_vec()));
    assert_eq!(
        h.next_event().await,
        SessionEvent::Output(b"again".to_vec())
    );
}

#[tokio::test(start_paused = true)]
async fn the_network_returning_or_a_reconnect_command_skips_the_wait() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::Network(NetworkKind::Unreachable)),
        Attempt::Fail(ConnectError::Network(NetworkKind::Unreachable)),
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // attempt 1, 1 s
    next_state(&h).await; // attempt 2, 2 s
    let t = Instant::now();
    m.network_changed(true);
    next_state(&h).await; // attempt 3, 4 s
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    let t = Instant::now();
    h.reconnect();
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}

#[tokio::test(start_paused = true)]
async fn non_network_failures_while_reconnecting_stop_retries() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Fail(ConnectError::HostKeyChanged)]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // Reconnecting
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test(start_paused = true)]
async fn close_works_while_waiting_and_while_prompting() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.feed(ReadEvent::Lost);
    next_state(&h).await; // Reconnecting
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );

    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert!(matches!(
        h.next_event().await,
        SessionEvent::TrustPrompt { .. }
    ));
    h.close();
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_resize_during_a_prompt_is_applied_once_connected() {
    let m = manager();
    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.resize(TermSize::new(100, 30));
    settle().await;
    h.answer_trust(prompt_id, true);
    assert_eq!(h.next_event().await, connected());
    settle().await;
    assert_eq!(
        world.log(),
        vec!["connect 80x24 reconnect=false", "resize 100x30"]
    );

    let world = World::new(&[Attempt::AskTrust]);
    let h = open(&m, &world);
    h.next_event().await;
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, false);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
}

#[tokio::test(start_paused = true)]
async fn a_full_backlog_stops_reading_until_the_ui_catches_up() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    let chunk = vec![b'x'; 128 * 1024];
    for _ in 0..20 {
        world.feed(ReadEvent::Data(chunk.clone()));
    }
    settle().await;
    let taken = world.taken.load(Ordering::SeqCst);
    assert!(taken <= 9, "read {taken} chunks past a 1 MiB backlog");
    let mut received = 0;
    while received < 20 * chunk.len() {
        match h.next_event().await {
            SessionEvent::Output(bytes) => received += bytes.len(),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(world.taken.load(Ordering::SeqCst), 20);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_driver_closes_as_internal() {
    let m = manager();
    let world = World::new(&[Attempt::Panic]);
    let h = open(&m, &world);
    assert_eq!(h.next_event().await, connecting());
    assert!(matches!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Internal(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_closes_the_connection() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    drop(h);
    settle().await;
    assert_eq!(world.log().last().map(String::as_str), Some("close"));
}

/// Fails a test that would otherwise hang.
async fn soon<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), f)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[tokio::test(start_paused = true)]
async fn a_stuck_write_neither_blocks_output_nor_close() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.stall_writes(true);
    h.send(b"paste".to_vec());
    settle().await;

    world.feed(ReadEvent::Data(b"echo".to_vec()));
    assert_eq!(
        soon("output", h.next_event()).await,
        SessionEvent::Output(b"echo".to_vec())
    );
    h.resize(TermSize::new(100, 30));
    let t = Instant::now();
    h.close();
    assert_eq!(
        soon("close", h.next_event()).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert!(t.elapsed() <= Duration::from_secs(3), "{:?}", t.elapsed());
    settle().await;
    // The stuck write never finished; dropping the writer tears the connection down.
    assert_eq!(world.log(), vec!["connect 80x24 reconnect=false"]);
    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn input_queued_behind_a_slow_write_keeps_its_order() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.stall_writes(true);
    h.send(b"a".to_vec());
    h.send(b"b".to_vec());
    h.resize(TermSize::new(100, 30));
    h.send(b"c".to_vec());
    settle().await;
    world.feed(ReadEvent::Data(b"still reading".to_vec()));
    assert_eq!(
        soon("output", h.next_event()).await,
        SessionEvent::Output(b"still reading".to_vec())
    );
    assert_eq!(world.log(), vec!["connect 80x24 reconnect=false"]);

    world.stall_writes(false);
    settle().await;
    h.close();
    assert_eq!(
        soon("close", h.next_event()).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    settle().await;
    assert_eq!(
        world.log(),
        vec![
            "connect 80x24 reconnect=false",
            "write a",
            "write b",
            "resize 100x30",
            "write c",
            "close"
        ]
    );
    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_during_a_stuck_write_drops_the_connection() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.stall_writes(true);
    h.send(b"paste".to_vec());
    settle().await;
    drop(h);
    soon("the writer to drop", async {
        while world.writers_dropped.load(Ordering::SeqCst) == 0 {
            settle().await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_during_a_stuck_write_still_reconnects() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.stall_writes(true);
    h.send(b"paste".to_vec());
    settle().await;
    world.feed(ReadEvent::Lost);
    assert!(matches!(
        soon("reconnecting", next_state(&h)).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    assert!(matches!(
        soon("reconnected", next_state(&h)).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(soon("connected", next_state(&h)).await, connected());
    world.stall_writes(false);
    h.send(b"after".to_vec());
    settle().await;
    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
    let log = world.log();
    assert_eq!(
        log.last().map(String::as_str),
        Some("write after"),
        "{log:?}"
    );
    assert!(!log.iter().any(|l| l == "write paste"), "{log:?}");
}

#[tokio::test(start_paused = true)]
async fn graphical_input_and_events_are_relayed() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    let resized = SessionEvent::DesktopResized {
        width: 1440,
        height: 900,
    };
    world.feed(ReadEvent::Event(resized.clone()));
    assert_eq!(h.next_event().await, resized);
    h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: true,
    });
    h.send_clipboard("copied".into());
    h.request_size(RemoteSize {
        width: 1280,
        height: 800,
        scale_percent: 100,
    });
    settle().await;
    assert_eq!(
        world.log()[1..],
        [
            "input Button { button: Left, down: true }",
            "clipboard copied",
            "size 1280x800@100",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_requested_size_is_asked_again_after_a_reconnect() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    // Asked before the first connection is up: sent once it is.
    h.request_size(RemoteSize {
        width: 800,
        height: 600,
        scale_percent: 100,
    });
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    h.request_size(RemoteSize {
        width: 1024,
        height: 768,
        scale_percent: 100,
    });
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    settle().await;
    assert_eq!(
        world.log(),
        vec![
            // The first attempt started before the request was read.
            "connect 80x24 reconnect=false",
            "size 800x600@100",
            "connect 80x24 reconnect=true wanted=1024x768@100",
            "size 1024x768@100",
        ]
    );
}

fn guest_off() -> SessionEvent {
    SessionEvent::State(SessionState::GuestOff)
}

#[tokio::test(start_paused = true)]
async fn power_goes_to_the_writer_while_connected() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    h.power(PowerAction::Reboot);
    h.send(b"after".to_vec());
    h.power(PowerAction::Shutdown);
    settle().await;
    assert_eq!(
        world.log()[1..],
        ["power Reboot", "write after", "power Shutdown"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_guest_switched_off_waits_and_close_ends_it() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::GuestOff);
    assert_eq!(next_state(&h).await, guest_off());
    // No retry, however long it waits.
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(world.connects(), 1);
    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
    // Commands that mean nothing while off are ignored; other power actions too.
    h.power(PowerAction::Reboot);
    h.reconnect();
    h.send(b"x".to_vec());
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
    assert_eq!(world.connects(), 1);
    assert!(!world.log().iter().any(|l| l.starts_with("power")));
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_that_finds_the_guest_off_waits_instead_of_closing() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Fail(ConnectError::GuestOff)]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    assert_eq!(next_state(&h).await, guest_off());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(world.connects(), 2);
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_quick_loss_after_manual_start_gets_a_fresh_retry_budget() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::GuestOff),
        Attempt::Ok,
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    assert_eq!(next_state(&h).await, guest_off());
    tokio::time::sleep(Duration::from_secs(600)).await;
    h.power(PowerAction::Start);
    assert_eq!(next_state(&h).await, connecting());
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::Lost);
    assert_eq!(
        next_state(&h).await,
        SessionEvent::State(SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1,
        })
    );
    h.close();
}

#[tokio::test(start_paused = true)]
async fn start_from_the_off_state_reconnects_with_start_set() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::GuestOff);
    assert_eq!(next_state(&h).await, guest_off());
    h.power(PowerAction::Start);
    assert_eq!(next_state(&h).await, connecting());
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
    assert_eq!(
        world.log(),
        vec![
            "connect 80x24 reconnect=false",
            "connect 80x24 reconnect=true start=true",
        ]
    );
    // The new connection works as usual.
    h.power(PowerAction::Stop);
    settle().await;
    assert_eq!(world.log().last().map(String::as_str), Some("power Stop"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_start_says_why_and_stays_off() {
    let m = manager();
    let world = World::new(&[
        Attempt::Ok,
        Attempt::Fail(ConnectError::AuthFailed(Some("Token rejected".into()))),
        Attempt::Fail(ConnectError::Network(NetworkKind::Timeout)),
        Attempt::Ok,
    ]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::GuestOff);
    assert_eq!(next_state(&h).await, guest_off());
    h.power(PowerAction::Start);
    assert_eq!(h.next_event().await, connecting());
    assert_eq!(
        h.next_event().await,
        SessionEvent::Notice {
            message: "Token rejected".into()
        }
    );
    // The off screen comes back, and no retry follows.
    assert_eq!(h.next_event().await, guest_off());
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(world.connects(), 2);
    // A second failure is no different, and a later Start can still work.
    h.power(PowerAction::Start);
    assert_eq!(h.next_event().await, connecting());
    assert!(matches!(h.next_event().await, SessionEvent::Notice { .. }));
    assert_eq!(h.next_event().await, guest_off());
    h.power(PowerAction::Start);
    assert_eq!(next_state(&h).await, connecting());
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
}

#[tokio::test(start_paused = true)]
async fn close_while_starting_closes() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::AskTrust]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::GuestOff);
    assert_eq!(next_state(&h).await, guest_off());
    h.power(PowerAction::Start);
    assert!(matches!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    ));
    assert!(matches!(
        h.next_event().await,
        SessionEvent::TrustPrompt { .. }
    ));
    h.close();
    assert_eq!(
        next_state(&h).await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test(start_paused = true)]
async fn sizes_asked_for_while_off_are_used_by_the_start() {
    let m = manager();
    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    world.feed(ReadEvent::GuestOff);
    assert_eq!(next_state(&h).await, guest_off());
    h.resize(TermSize::new(100, 30));
    h.request_size(RemoteSize {
        width: 1024,
        height: 768,
        scale_percent: 100,
    });
    h.power(PowerAction::Start);
    assert_eq!(next_state(&h).await, connecting());
    assert!(matches!(
        next_state(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(next_state(&h).await, connected());
    settle().await;
    assert_eq!(
        world.log(),
        vec![
            "connect 80x24 reconnect=false",
            "connect 100x30 reconnect=true wanted=1024x768@100 start=true",
            "size 1024x768@100",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn flooding_a_stalled_writer_terminates_and_releases_it() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    next_state(&h).await;
    next_state(&h).await;
    world.stall_writes(true);
    for _ in 0..300 {
        h.send(vec![0; 64 * 1024]);
        settle().await;
    }
    assert!(matches!(
        soon("overload close", h.next_event()).await,
        SessionEvent::Closed(CloseReason::Internal(_))
    ));
    settle().await;
    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn oversized_clipboard_rejection_preserves_the_live_session() {
    let m = manager();
    let world = World::new(&[Attempt::Ok]);
    let h = open(&m, &world);
    assert_eq!(next_state(&h).await, connecting());
    assert_eq!(next_state(&h).await, connected());
    assert!(!h.send_clipboard("x".repeat(1024 * 1024 + 1)));
    assert!(
        matches!(h.next_event().await, SessionEvent::Notice { message } if message.contains("1 MiB"))
    );
    assert!(h.send_clipboard("accepted".into()));
    h.input(InputEvent::Key {
        usage: 4,
        down: true,
    });
    h.input(InputEvent::Key {
        usage: 4,
        down: false,
    });
    settle().await;
    assert_eq!(
        world.log()[1..],
        [
            "clipboard accepted",
            "input Key { usage: 4, down: true }",
            "input Key { usage: 4, down: false }"
        ]
    );
    assert_eq!(world.connects(), 1);
}

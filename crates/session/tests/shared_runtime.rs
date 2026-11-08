//! Every `SessionManager::new()` in the process shares one runtime.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_session::{
    ConnectCtx, ConnectError, Driver, ReadEvent, Reader, SessionEvent, SessionManager,
    SessionState, TermSize, Writer,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

struct Scripted(Arc<Mutex<Option<mpsc::UnboundedReceiver<ReadEvent>>>>);
struct Feed(mpsc::UnboundedReceiver<ReadEvent>);
struct Sink;

impl Driver for Scripted {
    type Reader = Feed;
    type Writer = Sink;

    async fn connect(&mut self, _ctx: ConnectCtx<'_>) -> Result<(Feed, Sink), ConnectError> {
        let rx = self.0.lock().unwrap().take().expect("one connect");
        Ok((Feed(rx), Sink))
    }
}

impl Reader for Feed {
    async fn next(&mut self) -> ReadEvent {
        self.0.recv().await.unwrap_or(ReadEvent::Lost)
    }
}

impl Writer for Sink {
    async fn write(&mut self, _data: Vec<u8>) {}
    async fn resize(&mut self, _size: TermSize) {}
    async fn close(&mut self) {}
}

#[test]
fn managers_share_one_runtime() {
    let a = SessionManager::new().unwrap();
    let b = SessionManager::new().unwrap();
    assert_eq!(a.runtime().id(), b.runtime().id());
    // A spawned task runs on a worker thread of the shared runtime.
    let worker = a.runtime().block_on(async {
        tokio::spawn(async { std::thread::current().name().map(str::to_owned) })
            .await
            .unwrap()
    });
    assert_eq!(worker.as_deref(), Some("halo-session"));
}

#[test]
fn dropping_a_manager_leaves_sessions_on_another_running() {
    let a = SessionManager::new().unwrap();
    let b = SessionManager::new().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = b.open(Scripted(Arc::new(Mutex::new(Some(rx)))), TermSize::DEFAULT);
    let rt = b.runtime().clone();
    rt.block_on(async {
        loop {
            let e = timeout(Duration::from_secs(5), handle.next_event())
                .await
                .expect("connects");
            if e == SessionEvent::State(SessionState::Connected) {
                break;
            }
        }
    });
    drop(a);
    tx.send(ReadEvent::Data(b"still alive".to_vec())).unwrap();
    let got = rt.block_on(async {
        loop {
            let e = timeout(Duration::from_secs(5), handle.next_event())
                .await
                .expect("an event after the other manager dropped");
            if matches!(e, SessionEvent::Output(_)) {
                return e;
            }
        }
    });
    assert_eq!(got, SessionEvent::Output(b"still alive".to_vec()));
}

#[test]
fn close_all_ends_this_managers_sessions_only() {
    let a = SessionManager::new().unwrap();
    let b = SessionManager::new().unwrap();
    let (_tx_a, rx_a) = mpsc::unbounded_channel();
    let (_tx_b, rx_b) = mpsc::unbounded_channel();
    let ha = a.open(
        Scripted(Arc::new(Mutex::new(Some(rx_a)))),
        TermSize::DEFAULT,
    );
    let hb = b.open(
        Scripted(Arc::new(Mutex::new(Some(rx_b)))),
        TermSize::DEFAULT,
    );
    let rt = a.runtime().clone();
    let connected = |h: &halo_session::SessionHandle| {
        rt.block_on(async {
            loop {
                let e = timeout(Duration::from_secs(5), h.next_event())
                    .await
                    .expect("connects");
                if e == SessionEvent::State(SessionState::Connected) {
                    break;
                }
            }
        })
    };
    connected(&ha);
    connected(&hb);
    a.close_all();
    let closed = rt.block_on(async {
        loop {
            let e = timeout(Duration::from_secs(5), ha.next_event())
                .await
                .expect("closes");
            if matches!(e, SessionEvent::Closed(_)) {
                return e;
            }
        }
    });
    assert_eq!(
        closed,
        SessionEvent::Closed(halo_session::CloseReason::UserClosed)
    );
    // The other manager's session is still open.
    let idle = rt.block_on(async {
        timeout(Duration::from_millis(300), hb.next_event())
            .await
            .is_err()
    });
    assert!(idle);
}

#[test]
fn dropping_a_manager_closes_its_sessions() {
    let manager = SessionManager::new().unwrap();
    let (_tx, rx) = mpsc::unbounded_channel();
    let handle = manager.open(Scripted(Arc::new(Mutex::new(Some(rx)))), TermSize::DEFAULT);
    let rt = manager.runtime().clone();
    rt.block_on(async {
        loop {
            let e = timeout(Duration::from_secs(5), handle.next_event())
                .await
                .expect("connects");
            if e == SessionEvent::State(SessionState::Connected) {
                break;
            }
        }
    });
    drop(manager);
    let closed = rt.block_on(async {
        loop {
            let e = timeout(Duration::from_secs(5), handle.next_event())
                .await
                .expect("closes after the manager dropped");
            if matches!(e, SessionEvent::Closed(_)) {
                return e;
            }
        }
    });
    assert_eq!(
        closed,
        SessionEvent::Closed(halo_session::CloseReason::UserClosed)
    );
}

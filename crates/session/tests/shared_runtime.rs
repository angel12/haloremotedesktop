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

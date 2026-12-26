use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use tokio::sync::Notify;

use crate::events::{CloseReason, SessionEvent};

/// Largest `Output` event handed to the UI in one pull.
pub const OUTPUT_CHUNK: usize = 64 * 1024;
/// Above this many undelivered output bytes, the session stops reading the
/// connection, so SSH flow control pushes back on the server.
pub const MAX_BACKLOG: usize = 1024 * 1024;

/// Events waiting for the UI. Consecutive output is merged into chunks of up
/// to [`OUTPUT_CHUNK`] bytes. After `Closed`, nothing more is accepted and
/// every pull returns `Closed` again.
#[derive(Default)]
pub struct EventQueue {
    inner: Mutex<Inner>,
    ready: Notify,
    drained: Notify,
}

#[derive(Default)]
struct Inner {
    events: VecDeque<SessionEvent>,
    backlog: usize,
    closed: Option<CloseReason>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues an event. Cursor, clipboard, bell and desktop-size events replace one of the
    /// same kind that the UI hasn't taken yet (in place), so a server that
    /// sends them faster than the UI pulls can't grow the queue.
    pub fn push(&self, event: SessionEvent) {
        let mut inner = self.lock();
        if inner.closed.is_some() {
            return;
        }
        let pending = match &event {
            SessionEvent::Cursor { .. } => inner
                .events
                .iter_mut()
                .find(|e| matches!(e, SessionEvent::Cursor { .. })),
            SessionEvent::ClipboardEcho
            | SessionEvent::Clipboard { .. }
            | SessionEvent::RichClipboard { .. } => inner.events.iter_mut().find(|e| {
                matches!(
                    e,
                    SessionEvent::ClipboardEcho
                        | SessionEvent::Clipboard { .. }
                        | SessionEvent::RichClipboard { .. }
                )
            }),
            SessionEvent::Bell => inner
                .events
                .iter_mut()
                .find(|e| matches!(e, SessionEvent::Bell)),
            SessionEvent::DesktopResized { .. } => inner
                .events
                .iter_mut()
                .find(|e| matches!(e, SessionEvent::DesktopResized { .. })),
            SessionEvent::RemoteWindows { .. } => inner
                .events
                .iter_mut()
                .find(|e| matches!(e, SessionEvent::RemoteWindows { .. })),
            _ => None,
        };
        match pending {
            Some(slot) => *slot = event,
            None => inner.events.push_back(event),
        }
        drop(inner);
        self.ready.notify_one();
    }

    pub fn push_output(&self, mut bytes: &[u8]) {
        let mut inner = self.lock();
        if inner.closed.is_some() || bytes.is_empty() {
            return;
        }
        inner.backlog += bytes.len();
        while !bytes.is_empty() {
            let room = match inner.events.back() {
                Some(SessionEvent::Output(last)) => OUTPUT_CHUNK - last.len(),
                _ => 0,
            };
            if room == 0 {
                let take = bytes.len().min(OUTPUT_CHUNK);
                inner
                    .events
                    .push_back(SessionEvent::Output(bytes[..take].to_vec()));
                bytes = &bytes[take..];
            } else if let Some(SessionEvent::Output(last)) = inner.events.back_mut() {
                let take = bytes.len().min(room);
                last.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
            }
        }
        drop(inner);
        self.ready.notify_one();
    }

    /// Queues the final `Closed` event. Only the first call has any effect;
    /// returns whether this call closed the queue.
    pub fn close(&self, reason: CloseReason) -> bool {
        let mut inner = self.lock();
        if inner.closed.is_some() {
            return false;
        }
        inner.closed = Some(reason.clone());
        inner.events.push_back(SessionEvent::Closed(reason));
        drop(inner);
        self.ready.notify_one();
        true
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed.is_some()
    }

    /// The next event, waiting for one if needed.
    pub async fn next(&self) -> SessionEvent {
        loop {
            {
                let mut inner = self.lock();
                if let Some(event) = inner.events.pop_front() {
                    if let SessionEvent::Output(bytes) = &event {
                        inner.backlog -= bytes.len();
                        self.drained.notify_one();
                    }
                    self.drained.notify_one();
                    return event;
                }
                if let Some(reason) = &inner.closed {
                    return SessionEvent::Closed(reason.clone());
                }
            }
            self.ready.notified().await;
        }
    }

    pub fn has_room(&self) -> bool {
        let inner = self.lock();
        inner.backlog <= MAX_BACKLOG && inner.events.len() < 256
    }

    /// Returns once the output backlog is at or below [`MAX_BACKLOG`]
    /// and fewer than 256 events are queued.
    pub async fn wait_for_room(&self) {
        while !self.has_room() {
            self.drained.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::events::SessionState;

    fn output(e: SessionEvent) -> Vec<u8> {
        match e {
            SessionEvent::Output(b) => b,
            other => panic!("expected output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn events_arrive_in_order_and_output_merges() {
        let q = EventQueue::new();
        q.push(SessionEvent::State(SessionState::Connected));
        q.push_output(b"ab");
        q.push_output(b"cd");
        q.push(SessionEvent::State(SessionState::Connecting));
        q.push_output(b"ef");
        assert_eq!(q.next().await, SessionEvent::State(SessionState::Connected));
        assert_eq!(output(q.next().await), b"abcd");
        assert_eq!(
            q.next().await,
            SessionEvent::State(SessionState::Connecting)
        );
        assert_eq!(output(q.next().await), b"ef");
    }

    #[tokio::test]
    async fn output_is_split_into_chunks() {
        let q = EventQueue::new();
        q.push_output(&[1u8; 100]);
        q.push_output(&vec![2u8; OUTPUT_CHUNK + 10]);
        let first = output(q.next().await);
        assert_eq!(first.len(), OUTPUT_CHUNK);
        assert_eq!(&first[..100], &[1u8; 100]);
        assert_eq!(output(q.next().await).len(), 110);
    }

    #[tokio::test]
    async fn closed_is_final_and_repeats() {
        let q = EventQueue::new();
        q.push_output(b"bye");
        assert!(q.close(CloseReason::UserClosed));
        assert!(!q.close(CloseReason::AuthFailed(None)));
        q.push_output(b"ignored");
        q.push(SessionEvent::State(SessionState::Connected));
        assert_eq!(output(q.next().await), b"bye");
        for _ in 0..3 {
            assert_eq!(
                q.next().await,
                SessionEvent::Closed(CloseReason::UserClosed)
            );
        }
        assert!(q.is_closed());
    }

    #[tokio::test]
    async fn backlog_pauses_until_the_ui_catches_up() {
        let q = Arc::new(EventQueue::new());
        q.push_output(&vec![0u8; MAX_BACKLOG + 1]);
        assert!(!q.has_room());
        let waiter = tokio::spawn({
            let q = q.clone();
            async move { q.wait_for_room().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        q.next().await;
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("room after one pull")
            .unwrap();
        assert!(q.has_room());
    }

    fn cursor(width: u32) -> SessionEvent {
        SessionEvent::Cursor {
            width,
            height: 1,
            hotspot_x: 0,
            hotspot_y: 0,
            rgba: vec![0; 4],
        }
    }

    fn clip(text: &str) -> SessionEvent {
        SessionEvent::Clipboard { text: text.into() }
    }

    #[tokio::test]
    async fn pending_cursor_and_clipboard_events_coalesce() {
        let q = EventQueue::new();
        q.push(cursor(1));
        q.push(clip("a"));
        q.push(SessionEvent::Bell);
        for w in 2..=1000 {
            q.push(cursor(w));
            q.push(clip(&w.to_string()));
        }
        assert_eq!(q.next().await, cursor(1000));
        assert_eq!(q.next().await, clip("1000"));
        assert_eq!(q.next().await, SessionEvent::Bell);
        q.push(SessionEvent::RichClipboard { parts: vec![] });
        q.push(SessionEvent::ClipboardEcho);
        assert_eq!(q.next().await, SessionEvent::ClipboardEcho);
        // Once taken, a new one queues again.
        q.push(cursor(7));
        q.push(cursor(8));
        q.push(SessionEvent::Bell);
        assert_eq!(q.next().await, cursor(8));
        assert_eq!(q.next().await, SessionEvent::Bell);
        q.close(CloseReason::UserClosed);
        assert_eq!(
            q.next().await,
            SessionEvent::Closed(CloseReason::UserClosed)
        );
    }

    #[tokio::test]
    async fn next_waits_for_a_push() {
        let q = Arc::new(EventQueue::new());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        q.push_output(b"x");
        assert_eq!(output(reader.await.unwrap()), b"x");
    }
}

#[cfg(test)]
mod flood_tests {
    use super::*;
    #[tokio::test]
    async fn bell_and_resize_flood_preserves_close() {
        let q = EventQueue::new();
        for width in 1..20_000 {
            q.push(SessionEvent::Bell);
            q.push(SessionEvent::DesktopResized { width, height: 1 });
        }
        q.close(CloseReason::UserClosed);
        assert_eq!(q.next().await, SessionEvent::Bell);
        assert_eq!(
            q.next().await,
            SessionEvent::DesktopResized {
                width: 19_999,
                height: 1
            }
        );
        assert_eq!(
            q.next().await,
            SessionEvent::Closed(CloseReason::UserClosed)
        );
    }
}

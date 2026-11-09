//! The WebSocket hub: which devices have `/stream` open, and fan-out of
//! `changed` / `vault_gone` pokes and `signed_out` closes.
//!
//! Pokes go through a bounded queue per socket; `signed_out` has its own
//! slot, so it arrives (ahead of any queued pokes) even when the queue is full.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_server_api::{SignOutReason, StreamEvent};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// Messages queued per socket before a slow reader is dropped (it reconnects
/// and pulls).
const QUEUE: usize = 256;

/// Sockets allowed to wait for their first (auth) message at once.
pub const MAX_UNAUTHENTICATED: usize = 256;

/// What the hub sends a socket task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubMessage {
    /// Forward this event.
    Event(StreamEvent),
    /// Send `{ "signed_out": reason }` and close.
    SignOut(SignOutReason),
}

struct Subscriber {
    id: u64,
    device_id: Uuid,
    tx: mpsc::Sender<HubMessage>,
    sign_out: oneshot::Sender<SignOutReason>,
}

impl Subscriber {
    fn sign_out(self, reason: SignOutReason) {
        let _ = self.sign_out.send(reason);
    }
}

#[derive(Default)]
pub struct Hub {
    by_user: Mutex<HashMap<Uuid, Vec<Subscriber>>>,
    next_id: AtomicU64,
    unauthenticated: Arc<AtomicUsize>,
}

/// One open stream. Dropping it unsubscribes.
pub struct Subscription {
    hub: Arc<Hub>,
    user_id: Uuid,
    id: u64,
    rx: mpsc::Receiver<HubMessage>,
    /// `None` once it resolved.
    sign_out: Option<oneshot::Receiver<SignOutReason>>,
    signed_out: bool,
}

impl Subscription {
    /// The next message: a sign-out first if there is one, else the next
    /// queued event. `None` once the hub dropped this stream (a slow reader)
    /// and its queue is drained, or after the sign-out was delivered.
    pub async fn next(&mut self) -> Option<HubMessage> {
        enum Woke {
            SignOut(Result<SignOutReason, oneshot::error::RecvError>),
            Queue(Option<HubMessage>),
        }
        if self.signed_out {
            return None;
        }
        let Some(sign_out) = self.sign_out.as_mut() else {
            return self.rx.recv().await;
        };
        let woke = tokio::select! {
            biased;
            reason = sign_out => Woke::SignOut(reason),
            message = self.rx.recv() => Woke::Queue(message),
        };
        match woke {
            Woke::SignOut(reason) => {
                self.sign_out = None;
                match reason {
                    Ok(reason) => {
                        self.signed_out = true;
                        Some(HubMessage::SignOut(reason))
                    }
                    // Dropped without a sign-out: what's queued, then the end.
                    Err(_) => self.rx.recv().await,
                }
            }
            Woke::Queue(Some(message)) => Some(message),
            // The queue's sender went with the subscriber; a sign-out sent
            // at the same moment still counts.
            Woke::Queue(None) => {
                let reason = self.sign_out.take()?.try_recv().ok()?;
                self.signed_out = true;
                Some(HubMessage::SignOut(reason))
            }
        }
    }
}

/// A socket still waiting for its auth message; dropping it frees the place.
pub struct Unauthenticated(Arc<AtomicUsize>);

impl Drop for Unauthenticated {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut map = self.hub.lock();
        if let Some(list) = map.get_mut(&self.user_id) {
            list.retain(|s| s.id != self.id);
            if list.is_empty() {
                map.remove(&self.user_id);
            }
        }
    }
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub::default())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Vec<Subscriber>>> {
        match self.by_user.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn subscribe(self: &Arc<Self>, user_id: Uuid, device_id: Uuid) -> Subscription {
        let (tx, rx) = mpsc::channel(QUEUE);
        let (sign_out_tx, sign_out) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().entry(user_id).or_default().push(Subscriber {
            id,
            device_id,
            tx,
            sign_out: sign_out_tx,
        });
        Subscription {
            hub: self.clone(),
            user_id,
            id,
            rx,
            sign_out: Some(sign_out),
            signed_out: false,
        }
    }

    /// A place for a socket that hasn't authenticated yet, or `None` when
    /// [`MAX_UNAUTHENTICATED`] are already waiting.
    pub fn begin_unauthenticated(&self) -> Option<Unauthenticated> {
        let counter = &self.unauthenticated;
        if counter.fetch_add(1, Ordering::SeqCst) >= MAX_UNAUTHENTICATED {
            counter.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Unauthenticated(counter.clone()))
    }

    /// Open streams, for tests and the admin UI.
    pub fn connection_count(&self) -> usize {
        self.lock().values().map(Vec::len).sum()
    }

    /// Delivers to every stream of these users. A full or closed queue drops
    /// that subscriber.
    pub fn notify_users(&self, users: &[Uuid], event: &StreamEvent) {
        let mut map = self.lock();
        for user in users {
            if let Some(list) = map.get_mut(user) {
                list.retain(|s| s.tx.try_send(HubMessage::Event(event.clone())).is_ok());
            }
        }
    }

    /// Signs out one device's streams.
    pub fn sign_out_device(&self, device_id: Uuid, reason: SignOutReason) {
        let mut map = self.lock();
        for list in map.values_mut() {
            let (gone, kept) = std::mem::take(list)
                .into_iter()
                .partition(|s| s.device_id == device_id);
            *list = kept;
            for s in gone {
                s.sign_out(reason);
            }
        }
        map.retain(|_, list| !list.is_empty());
    }

    /// Signs out every stream of a user.
    pub fn sign_out_user(&self, user_id: Uuid, reason: SignOutReason) {
        if let Some(list) = self.lock().remove(&user_id) {
            for s in list {
                s.sign_out(reason);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn events_reach_only_the_named_users() {
        let hub = Hub::new();
        let (ada, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let mut a1 = hub.subscribe(ada, Uuid::new_v4());
        let mut a2 = hub.subscribe(ada, Uuid::new_v4());
        let mut b = hub.subscribe(bob, Uuid::new_v4());
        assert_eq!(hub.connection_count(), 3);
        let event = StreamEvent::Changed {
            changed: Uuid::new_v4(),
            seq: 3,
        };
        hub.notify_users(&[ada], &event);
        assert_eq!(a1.next().await, Some(HubMessage::Event(event.clone())));
        assert_eq!(a2.next().await, Some(HubMessage::Event(event)));
        assert!(b.rx.try_recv().is_err());
        drop(a2);
        assert_eq!(hub.connection_count(), 2);
    }

    #[tokio::test]
    async fn sign_outs_close_the_right_streams() {
        let hub = Hub::new();
        let ada = Uuid::new_v4();
        let mac = Uuid::new_v4();
        let mut on_mac = hub.subscribe(ada, mac);
        let mut on_phone = hub.subscribe(ada, Uuid::new_v4());
        hub.sign_out_device(mac, SignOutReason::Revoked);
        assert_eq!(
            on_mac.next().await,
            Some(HubMessage::SignOut(SignOutReason::Revoked))
        );
        assert_eq!(on_mac.next().await, None, "signed out");
        assert!(on_phone.rx.try_recv().is_err());
        hub.sign_out_user(ada, SignOutReason::Disabled);
        assert_eq!(
            on_phone.next().await,
            Some(HubMessage::SignOut(SignOutReason::Disabled))
        );
        assert_eq!(hub.connection_count(), 0);
    }

    #[tokio::test]
    async fn slow_readers_are_dropped() {
        let hub = Hub::new();
        let ada = Uuid::new_v4();
        let mut sub = hub.subscribe(ada, Uuid::new_v4());
        let event = StreamEvent::VaultGone {
            vault_gone: Uuid::new_v4(),
        };
        for _ in 0..=QUEUE {
            hub.notify_users(&[ada], &event);
        }
        assert_eq!(hub.connection_count(), 0);
        let mut received = 0;
        while sub.next().await.is_some() {
            received += 1;
        }
        assert_eq!(received, QUEUE);
    }

    #[tokio::test]
    async fn a_full_queue_still_gets_the_sign_out_first() {
        let hub = Hub::new();
        let ada = Uuid::new_v4();
        let device = Uuid::new_v4();
        let mut sub = hub.subscribe(ada, device);
        let event = StreamEvent::VaultGone {
            vault_gone: Uuid::new_v4(),
        };
        for _ in 0..QUEUE {
            hub.notify_users(&[ada], &event);
        }
        assert_eq!(hub.connection_count(), 1, "full, not over");
        hub.sign_out_device(device, SignOutReason::Revoked);
        assert_eq!(
            sub.next().await,
            Some(HubMessage::SignOut(SignOutReason::Revoked))
        );
        assert_eq!(sub.next().await, None);
    }

    #[test]
    fn unauthenticated_sockets_are_capped() {
        let hub = Hub::new();
        let held: Vec<_> = (0..MAX_UNAUTHENTICATED)
            .map(|_| hub.begin_unauthenticated().unwrap())
            .collect();
        assert!(hub.begin_unauthenticated().is_none());
        drop(held);
        assert!(hub.begin_unauthenticated().is_some());
    }
}

//! Nonblocking admission for duplex protocols: overflow terminates the queue
//! instead of waiting in a reader for a writer that needs that reader to progress.
use std::sync::Arc;
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};

/// Maximum queued payload, in addition to one item owned by the consumer.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Small messages also have a finite retention bound.
pub const MAX_ITEMS: usize = 256;

struct Entry<T> {
    value: T,
    _permit: OwnedSemaphorePermit,
}
/// A nonblocking sender. An admission error permanently terminates the queue.
pub struct Sender<T> {
    tx: mpsc::Sender<Entry<T>>,
    budget: Arc<Semaphore>,
    failed: watch::Sender<bool>,
    cost: fn(&T) -> usize,
}
impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            budget: self.budget.clone(),
            failed: self.failed.clone(),
            cost: self.cost,
        }
    }
}
/// The single consumer.
pub struct Receiver<T> {
    rx: mpsc::Receiver<Entry<T>>,
    failed: watch::Receiver<bool>,
    _keep_failure_open: watch::Sender<bool>,
}
/// Creates an item- and payload-bounded FIFO. `cost` includes owned payload bytes.
pub fn channel<T>(cost: fn(&T) -> usize) -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = mpsc::channel(MAX_ITEMS);
    let (failed, failure) = watch::channel(false);
    (
        Sender {
            tx,
            budget: Arc::new(Semaphore::new(MAX_BYTES)),
            failed: failed.clone(),
            cost,
        },
        Receiver {
            rx,
            failed: failure,
            _keep_failure_open: failed,
        },
    )
}
impl<T> Sender<T> {
    /// Admits an item without waiting; returns the item if the queue has failed.
    pub fn send(&self, value: T) -> Result<(), T> {
        let cost = (self.cost)(&value);
        if !*self.failed.borrow() && cost <= MAX_BYTES {
            if let Ok(permit) = self.budget.clone().try_acquire_many_owned(cost as u32) {
                match self.tx.try_send(Entry {
                    value,
                    _permit: permit,
                }) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        self.failed.send_replace(true);
                        return Err(e.into_inner().value);
                    }
                }
            }
        }
        self.failed.send_replace(true);
        Err(value)
    }
    /// Whether admission has permanently failed.
    pub fn is_failed(&self) -> bool {
        *self.failed.borrow()
    }
    /// Cancellation independent of queue capacity, including a stalled transport.
    pub fn cancel(&self) {
        self.failed.send_replace(true);
    }
    /// Observes cancellation without keeping the data sender alive.
    pub fn cancellation(&self) -> Cancellation {
        Cancellation(self.failed.subscribe())
    }
}

/// A cancellation observer that does not retain queued data or its sender.
#[derive(Debug)]
pub struct Cancellation(watch::Receiver<bool>);
impl Cancellation {
    /// Waits for overload, explicit cancellation, or destruction of the queue.
    pub async fn cancelled(&mut self) {
        let _ = self.0.wait_for(|failed| *failed).await;
    }
}

impl<T> std::fmt::Debug for Sender<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender")
            .field("failed", &self.is_failed())
            .finish_non_exhaustive()
    }
}
impl<T> Receiver<T> {
    /// Whether admission has permanently failed.
    pub fn is_failed(&self) -> bool {
        *self.failed.borrow()
    }
    /// Takes an available item without waiting.
    pub fn try_recv(&mut self) -> Result<T, mpsc::error::TryRecvError> {
        if self.is_failed() {
            return Err(mpsc::error::TryRecvError::Disconnected);
        }
        self.rx.try_recv().map(|entry| entry.value)
    }

    /// Cancel-safe receive; overload ends the stream and releases retained items.
    pub async fn recv(&mut self) -> Option<T> {
        tokio::select! {
            biased;
            _ = self.failed.wait_for(|failed| *failed) => {
                self.rx.close();
                while self.rx.try_recv().is_ok() {}
                None
            }
            entry = self.rx.recv() => entry.map(|entry| entry.value),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn ordinary_sender_drop_preserves_ordered_pending_items() {
        let (tx, mut rx) = channel(Vec::<u8>::capacity);
        tx.send(vec![1]).unwrap();
        tx.send(vec![2]).unwrap();
        drop(tx);
        assert_eq!(rx.recv().await, Some(vec![1]));
        assert_eq!(rx.recv().await, Some(vec![2]));
        assert_eq!(rx.recv().await, None);
    }

    #[tokio::test]
    async fn bytes_items_order_and_cancellation() {
        let (tx, mut rx) = channel(Vec::<u8>::len);
        tx.send(vec![1, 2]).unwrap();
        tx.send(vec![3]).unwrap();
        assert_eq!(rx.recv().await, Some(vec![1, 2]));
        assert_eq!(rx.recv().await, Some(vec![3]));
        for _ in 0..MAX_ITEMS {
            tx.send(vec![]).unwrap();
        }
        assert!(tx.send(vec![]).is_err());
        assert!(rx.recv().await.is_none());
        let (tx, mut rx) = channel(Vec::<u8>::len);
        assert!(tx.send(vec![0; MAX_BYTES + 1]).is_err());
        assert!(rx.recv().await.is_none());
        let (tx, mut rx) = channel(Vec::<u8>::len);
        tx.cancel();
        assert!(rx.recv().await.is_none());
    }
}

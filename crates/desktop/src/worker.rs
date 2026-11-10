//! Runs blocking core calls (Argon2 unlocks, SQLite, the keyring) off the UI thread.

use std::future::Future;

use iced::futures::channel::oneshot;

/// Runs `f` on its own thread; the future resolves with its result.
pub fn blocking<T, F>(f: F) -> impl Future<Output = T> + Send + 'static
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("halo-worker".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("couldn't start a worker thread");
    async move { rx.await.expect("a worker thread panicked") }
}

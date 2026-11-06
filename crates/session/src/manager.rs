use std::sync::Arc;

use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::watch;

use crate::driver::Driver;
use crate::events::{
    CloseReason, CredentialAnswer, InputEvent, PowerAction, RemoteSize, SessionEvent, TermSize,
};
use crate::machine::{run, Command, Shared};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

/// Owns the Tokio runtime every session runs on.
pub struct SessionManager {
    runtime: Option<Runtime>,
    handle: Handle,
    /// Bumped each time the network becomes available.
    network: watch::Sender<u64>,
}

impl SessionManager {
    /// A manager with its own multi-threaded runtime.
    pub fn new() -> std::io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("halo-session")
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();
        Ok(Self {
            runtime: Some(runtime),
            handle,
            network: watch::channel(0).0,
        })
    }

    /// A manager that runs sessions on an existing runtime (tests).
    pub fn with_handle(handle: Handle) -> Self {
        Self {
            runtime: None,
            handle,
            network: watch::channel(0).0,
        }
    }

    pub fn runtime(&self) -> &Handle {
        &self.handle
    }

    /// Starts a session. Its first event is `State(Connecting)`.
    pub fn open<D: Driver>(&self, driver: D, size: TermSize) -> SessionHandle {
        let events = Arc::new(EventQueue::new());
        let prompts = Arc::new(Prompts::new(events.clone()));
        let shared = Arc::new(Shared { events, prompts });
        let (tx, rx) = halo_bounded_queue::channel(Command::cost);
        let task = self.handle.spawn(run(
            driver,
            shared.clone(),
            rx,
            self.network.subscribe(),
            size,
        ));
        let watcher = shared.clone();
        self.handle.spawn(async move {
            if task.await.is_err() {
                watcher.events.close(CloseReason::Internal(
                    "The session stopped unexpectedly.".into(),
                ));
            }
        });
        SessionHandle { cmds: tx, shared }
    }

    /// Reachability changed. When it comes back, waiting reconnects retry at once.
    pub fn network_changed(&self, available: bool) {
        if available {
            self.network.send_modify(|n| *n = n.wrapping_add(1));
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The UI's handle to one session. Dropping it closes the session.
pub struct SessionHandle {
    cmds: halo_bounded_queue::Sender<Command>,
    shared: Arc<Shared>,
}

impl SessionHandle {
    fn submit(&self, command: Command) -> bool {
        if self.cmds.send(command).is_err() {
            self.shared.events.close(CloseReason::Internal(
                "The session input backlog exceeded its limit.".into(),
            ));
            return false;
        }
        true
    }

    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        self.shared.events.next().await
    }

    pub fn send(&self, bytes: Vec<u8>) {
        self.submit(Command::Send(bytes));
    }

    pub fn resize(&self, size: TermSize) {
        self.submit(Command::Resize(size));
    }

    pub fn input(&self, event: InputEvent) {
        self.submit(Command::Input(event));
    }

    /// Returns admission, not remote delivery. Rejected text must not be followed
    /// by a paste chord. A single oversized clipboard leaves the session alive.
    pub fn send_clipboard(&self, text: String) -> bool {
        // Reserve ample headroom in the 8 MiB downstream queues for UTF-16,
        // line-ending expansion, framing, and owned encoding capacities.
        if text.capacity() > 1024 * 1024 {
            self.shared.events.push(SessionEvent::Notice {
                message: "Clipboard text is too large. Copy at most 1 MiB and try again.".into(),
            });
            return false;
        }
        self.submit(Command::Clipboard(text))
    }

    /// Asks the remote desktop for this size in pixels (and scale, for RDP);
    /// asked again after a reconnect.
    pub fn request_size(&self, size: RemoteSize) {
        self.submit(Command::RequestSize(size));
    }

    /// Powers the remote machine on, off or around (Proxmox). From the off
    /// state, `Start` starts it and reconnects.
    pub fn power(&self, action: PowerAction) {
        self.submit(Command::Power(action));
    }

    /// Skips the current wait between reconnect attempts.
    pub fn reconnect(&self) {
        self.submit(Command::Reconnect);
    }

    pub fn close(&self) {
        self.submit(Command::Close);
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.shared.prompts.answer_trust(prompt_id, trust);
    }

    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.shared.prompts.answer_credential(prompt_id, answer);
    }

    pub fn answer_kbd(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        self.shared.prompts.answer_kbd(prompt_id, answers);
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.close();
    }
}

use std::sync::{Arc, OnceLock};

use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::watch;

use crate::driver::Driver;
use crate::events::{
    CloseReason, CredentialAnswer, InputEvent, PowerAction, RemoteSize, SessionEvent, TermSize,
};
use crate::machine::{run, Command, Shared};
use crate::prompts::Prompts;
use crate::queue::EventQueue;

/// The one runtime every `SessionManager::new()` in the process shares. It is
/// never shut down: managers come and go with their vaults, and the worker
/// threads idle when nothing runs. Dropping a manager ends its sessions (they
/// close with `UserClosed` through its shutdown channel); the runtime stays.
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn shared_runtime() -> std::io::Result<&'static Runtime> {
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let built = Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("halo-session")
        .enable_all()
        .build()?;
    // Another thread may have won the race: use its runtime, discard ours.
    if let Err(unused) = RUNTIME.set(built) {
        unused.shutdown_background();
    }
    Ok(RUNTIME.get().expect("set above"))
}

/// Runs sessions on the process-wide runtime (or a test's own handle).
pub struct SessionManager {
    handle: Handle,
    /// Bumped each time the network becomes available.
    network: watch::Sender<u64>,
    /// Bumped by `close_all`; every session this manager opened listens.
    shutdown: watch::Sender<u64>,
}

impl SessionManager {
    /// A manager on the shared process-wide runtime (2 worker threads, named
    /// `halo-session`), created on first use. Each manager has its own network signal.
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            handle: shared_runtime()?.handle().clone(),
            network: watch::channel(0).0,
            shutdown: watch::channel(0).0,
        })
    }

    /// A manager that runs sessions on an existing runtime (tests).
    pub fn with_handle(handle: Handle) -> Self {
        Self {
            handle,
            network: watch::channel(0).0,
            shutdown: watch::channel(0).0,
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
        let mut shutdown = self.shutdown.subscribe();
        self.handle.spawn(async move {
            let mut task = task;
            tokio::select! {
                result = &mut task => {
                    if result.is_err() {
                        watcher.events.close(CloseReason::Internal(
                            "The session stopped unexpectedly.".into(),
                        ));
                    }
                }
                _ = shutdown.changed() => {
                    task.abort();
                    watcher.events.close(CloseReason::UserClosed);
                }
            }
        });
        SessionHandle { cmds: tx, shared }
    }

    /// Ends every session this manager opened (a vault is being removed).
    /// Sessions opened afterwards are unaffected.
    pub fn close_all(&self) {
        self.shutdown.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Reachability changed. When it comes back, waiting reconnects retry at once.
    pub fn network_changed(&self, available: bool) {
        if available {
            self.network.send_modify(|n| *n = n.wrapping_add(1));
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
    pub fn send_clipboard(&self, mut text: String) -> bool {
        text.shrink_to_fit();
        // Reserve ample headroom in the 8 MiB downstream queues for UTF-16,
        // line-ending expansion, framing, and owned encoding capacities.
        if text.len() > 1024 * 1024 {
            self.shared.events.push(SessionEvent::Notice {
                message: "Clipboard text is too large. Copy at most 1 MiB and try again.".into(),
            });
            return false;
        }
        self.submit(Command::Clipboard(text))
    }

    pub fn send_rich_clipboard(
        &self,
        parts: Vec<halo_proto_rdp::clipboard::ClipboardPart>,
    ) -> bool {
        if !halo_proto_rdp::clipboard::valid_offer(&parts) {
            return false;
        }
        self.submit(Command::RichClipboard(parts))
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

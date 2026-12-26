//! Sync for one server (spec 2026-11-08 §5.2): one `/stream` WebSocket for
//! all of the user's vaults, reconnecting with backoff (1 s doubling to
//! 5 min) and polling every 60 s while it is down, and per vault a worker
//! that pulls on pokes and pushes after 1 s without local edits.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use halo_server_api::{
    ApiVersion, ErrorCode, RequestState, SignOutReason, StreamAuth, StreamEvent,
};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{sleep_until, timeout, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::loops::{pull, push, reset_cursor, SyncError};
use crate::transport::connect;
use crate::{ClientError, Engine, EngineError, Session};

/// The waits the driver uses. [`Timing::default`] is the spec's; tests shorten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// A local edit is pushed after this long without another one.
    pub push_quiet: Duration,
    /// While the stream is down, every vault pulls this often.
    pub poll_interval: Duration,
    /// First reconnect delay; doubles after each failure.
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
    /// How long the server gets to accept the stream's token.
    pub ready_timeout: Duration,
    /// A stream that delivers nothing (not even the server's 30 s pings) for
    /// this long is dead: reconnect.
    pub stream_idle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            push_quiet: Duration::from_secs(1),
            poll_interval: Duration::from_secs(60),
            backoff_initial: Duration::from_secs(1),
            backoff_max: Duration::from_secs(300),
            ready_timeout: Duration::from_secs(10),
            stream_idle: Duration::from_secs(75),
        }
    }
}

/// What the app shows for a server or one of its vaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncState {
    Synced,
    Syncing,
    /// "Can't reach `<host>`": edits queue and go out later.
    Offline {
        host: String,
    },
    /// "Sign in again": the session was refused; queued edits are kept.
    SignedOut,
    /// "Can't reach the directory": the server couldn't re-check this
    /// account with its LDAP/AD server at refresh. The session stays and
    /// retries with backoff; vaults keep working offline.
    DirectoryUnavailable {
        host: String,
    },
    /// "Update Halo to keep syncing": the server speaks a newer major API.
    UpdateRequired {
        server: ApiVersion,
    },
    /// A local problem that keeps sync from working (the rotated sign-in
    /// couldn't be saved to the Keychain); retried, `message` is for the user.
    Error {
        message: String,
    },
}

/// A shared-vault event for one vault, from the stream or a push result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultEvent {
    /// The member list or the log changed: refresh both.
    MembersChanged,
    /// The vault key was rotated to `key_id`. The vault's sync is paused
    /// until the engine holds that key ([`Engine::holds_key`]; tell the
    /// driver with [`ServerSync::keys_changed`]); then it pulls from 0.
    /// The server sends `members_changed` before this when members changed.
    Rekeyed { key_id: u32 },
    /// A push was refused as sealed under an older key: the vault is at
    /// `key_id`. Handled like [`VaultEvent::Rekeyed`].
    StaleKey { key_id: u32 },
}

/// Receives state changes, on the sync runtime. Implementations must not block.
pub trait SyncObserver: Send + Sync {
    /// The server-wide state (the stream, sign-in, the API version) changed.
    fn server_state(&self, state: SyncState);
    fn vault_state(&self, vault: Uuid, state: SyncState);
    /// The vault was deleted on the server or access to it was removed. Its
    /// worker has stopped; the local copy is untouched.
    fn vault_gone(&self, vault: Uuid);
    /// A shared-vault event for `vault` (see [`VaultEvent`]). Delivered even
    /// when the vault isn't added to this [`ServerSync`]. The default does
    /// nothing.
    fn vault_event(&self, _vault: Uuid, _event: VaultEvent) {}
    /// The stream became ready: on the first connect and after every
    /// reconnect. The server doesn't keep events for a stream that is down,
    /// so a [`VaultEvent`] sent meanwhile is lost; the driver pulls every
    /// vault, and this is the observer's cue to catch up on the rest (check
    /// each shared vault as on [`VaultEvent::MembersChanged`]). The default
    /// does nothing.
    fn stream_ready(&self) {}
    /// The server says `vault` has pending group grants (directory users a
    /// rule admits whose keys nobody has sealed yet): a Manager's device
    /// should fulfil them. Sent only to the vault's Managers' devices
    /// and not tied to a worker, like [`VaultEvent`]s.
    /// Not delivered for vaults reported gone. The default does nothing.
    fn pending_grants(&self, _vault: Uuid) {}
    /// `count` recovery requests are open (sent to confirmed Recovery
    /// holders' devices). The default does nothing.
    fn recovery_requests(&self, _count: u32) {}
    /// `count` Recovery admins wait for the seed to be shared with them
    /// (sent to confirmed holders). The default does nothing.
    fn recovery_holders(&self, _count: u32) {}
    /// `vault` has members approved for recovery whose grants a Manager's
    /// device should re-issue. The default does nothing.
    fn pending_recovers(&self, _vault: Uuid) {}
    /// The caller's own recovery request reached `state`. The default does
    /// nothing.
    fn recovery_request(&self, _state: RequestState) {}
}

/// See [`Shared::key_wait`].
enum KeyWait {
    /// Not waiting for a key.
    None,
    /// Waiting: the engine doesn't hold the needed key yet.
    Waiting,
    /// The key arrived: the cursor was reset, so pull before pushing.
    Resumed,
}

struct Worker {
    engine: Arc<dyn Engine>,
    pull: Arc<Notify>,
    push: Arc<Notify>,
    task: JoinHandle<()>,
}

fn save_error() -> SyncState {
    SyncState::Error {
        message: "Halo couldn't save the server sign-in on this device.".into(),
    }
}

struct Shared {
    session: Arc<Session>,
    observer: Arc<dyn SyncObserver>,
    timing: Timing,
    runtime: Handle,
    host: String,
    workers: Mutex<HashMap<Uuid, Worker>>,
    /// Signed out or update required: no more network calls.
    halted: Mutex<Option<SyncState>>,
    server_state: Mutex<SyncState>,
    stream_state: Mutex<SyncState>,
    vault_states: Mutex<HashMap<Uuid, SyncState>>,
    /// Vaults reported gone: later pokes for them are ignored.
    gone: Mutex<Vec<Uuid>>,
    /// Vaults waiting for a newer key generation (after `rekeyed` or a
    /// `stale_key` result): the generation the engine must hold.
    awaiting_key: Mutex<HashMap<Uuid, u32>>,
    /// Vaults whose next pull starts from cursor 0 ([`ServerSync::repull`]).
    repull: Mutex<HashSet<Uuid>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn halted(&self) -> Option<SyncState> {
        lock(&self.halted).clone()
    }

    fn set_server_state(&self, state: SyncState) {
        *lock(&self.stream_state) = state;
        self.report_server_state();
    }

    // A save can recover on any session call, without a new stream event.
    // Recompute under the state lock so recovery never restores stale status.
    fn report_server_state(&self) {
        let state = {
            let mut current = lock(&self.server_state);
            let state = if let Some(halted) = self.halted() {
                halted
            } else if *self.session.save_failed.borrow() {
                save_error()
            } else {
                lock(&self.stream_state).clone()
            };
            if *current == state {
                return;
            }
            *current = state.clone();
            state
        };
        self.observer.server_state(state);
    }

    fn set_vault_state(&self, vault: Uuid, state: SyncState) {
        let changed = lock(&self.vault_states).insert(vault, state.clone()) != Some(state.clone());
        if changed {
            self.observer.vault_state(vault, state);
        }
    }

    /// Stops all network work: the session was refused or the API is too new.
    fn halt(&self, state: SyncState) {
        {
            let mut halted = lock(&self.halted);
            if halted.is_some() {
                return;
            }
            *halted = Some(state.clone());
        }
        self.set_server_state(state.clone());
        let vaults: Vec<Uuid> = lock(&self.workers).keys().copied().collect();
        for vault in vaults {
            self.set_vault_state(vault, state.clone());
        }
    }

    fn pull_all(&self) {
        for w in lock(&self.workers).values() {
            w.pull.notify_one();
        }
    }

    fn pending_grants(&self, vault: Uuid) {
        if !lock(&self.gone).contains(&vault) {
            self.observer.pending_grants(vault);
        }
    }

    fn pending_recovers(&self, vault: Uuid) {
        if !lock(&self.gone).contains(&vault) {
            self.observer.pending_recovers(vault);
        }
    }

    fn vault_event(&self, vault: Uuid, event: VaultEvent) {
        if !lock(&self.gone).contains(&vault) {
            self.observer.vault_event(vault, event);
        }
    }

    fn poke(&self, vault: Uuid) {
        if lock(&self.gone).contains(&vault) {
            return;
        }
        if let Some(w) = lock(&self.workers).get(&vault) {
            w.pull.notify_one();
        }
    }

    /// Pauses `vault` until its engine holds `key_id`.
    fn await_key(&self, vault: Uuid, key_id: u32) {
        if !lock(&self.workers).contains_key(&vault) {
            return;
        }
        lock(&self.awaiting_key)
            .entry(vault)
            .and_modify(|k| *k = (*k).max(key_id))
            .or_insert(key_id);
    }

    /// Where `vault` stands in a key wait. Once the engine holds the key the
    /// wait ends and the saved cursor is reset to 0.
    fn key_wait(&self, vault: Uuid, engine: &dyn Engine) -> Result<KeyWait, EngineError> {
        let Some(needed) = lock(&self.awaiting_key).get(&vault).copied() else {
            return Ok(KeyWait::None);
        };
        if !engine.holds_key(needed) {
            return Ok(KeyWait::Waiting);
        }
        reset_cursor(engine)?;
        // A newer generation named meanwhile keeps the wait going.
        let mut waiting = lock(&self.awaiting_key);
        if waiting.get(&vault) == Some(&needed) {
            waiting.remove(&vault);
        }
        Ok(KeyWait::Resumed)
    }

    fn gone(&self, vault: Uuid) {
        lock(&self.awaiting_key).remove(&vault);
        {
            let mut gone = lock(&self.gone);
            if gone.contains(&vault) {
                return;
            }
            gone.push(vault);
        }
        if let Some(w) = lock(&self.workers).remove(&vault) {
            w.task.abort();
        }
        lock(&self.vault_states).remove(&vault);
        self.observer.vault_gone(vault);
    }

    /// Maps a failed pull or push onto the vault's (and server's) state.
    fn failed(&self, vault: Uuid, e: SyncError) {
        match e {
            SyncError::VaultGone => self.gone(vault),
            SyncError::NewKey { key_id } => {
                // Records under a key the engine lacks: pause like after a
                // `rekeyed` event, and let the observer fetch the new keys.
                self.await_key(vault, key_id);
                self.observer
                    .vault_event(vault, VaultEvent::Rekeyed { key_id });
            }
            SyncError::Client(ClientError::SignedOut(_)) => self.halt(SyncState::SignedOut),
            SyncError::Client(ClientError::UpdateRequired(server)) => {
                self.halt(SyncState::UpdateRequired { server })
            }
            SyncError::Client(ClientError::Unreachable(_) | ClientError::Certificate(_)) => self
                .set_vault_state(
                    vault,
                    SyncState::Offline {
                        host: self.host.clone(),
                    },
                ),
            SyncError::Client(ClientError::DirectoryUnavailable) => self.set_vault_state(
                vault,
                SyncState::DirectoryUnavailable {
                    host: self.host.clone(),
                },
            ),
            SyncError::Client(ClientError::Persist(_)) => {
                self.report_server_state();
                self.set_vault_state(vault, save_error());
            }
            // A server error or a local storage problem: retried with backoff;
            // the last state stands.
            SyncError::Client(_) | SyncError::Engine(_) => {}
        }
    }

    /// Pulls (optionally) and pushes; true when it worked or there is no
    /// point retrying (halted, gone).
    async fn sync_vault(&self, vault: Uuid, engine: &dyn Engine, pulling: bool) -> bool {
        if self.halted().is_some() {
            return true;
        }
        // After a rekey nothing is pulled or pushed until the new key is held
        // (records would be unreadable, pushes stale); then it all starts at 0.
        let mut pulling = pulling;
        match self.key_wait(vault, engine) {
            Ok(KeyWait::Waiting) => return true,
            Ok(KeyWait::Resumed) => pulling = true,
            Ok(KeyWait::None) => {}
            Err(e) => {
                self.failed(vault, SyncError::Engine(e));
                return false;
            }
        }
        // Asked to start over (records hidden before became visible): the
        // worker is the only writer of the cursor, so it resets it here.
        if lock(&self.repull).remove(&vault) {
            if let Err(e) = reset_cursor(engine) {
                self.failed(vault, SyncError::Engine(e));
                lock(&self.repull).insert(vault);
                return false;
            }
            pulling = true;
        }
        self.set_vault_state(vault, SyncState::Syncing);
        let result = async {
            if pulling {
                pull(&self.session, vault, engine).await?;
            }
            push(&self.session, vault, engine).await
        }
        .await;
        match result {
            Ok(report) => {
                if let Some(key_id) = report.stale_key_id {
                    // Sealed under an old key: wait for the new one. No poke
                    // here (an engine that already holds it would spin).
                    self.await_key(vault, key_id);
                    self.observer
                        .vault_event(vault, VaultEvent::StaleKey { key_id });
                }
                self.set_vault_state(vault, SyncState::Synced);
                true
            }
            Err(e) => {
                let rekeyed = matches!(e, SyncError::NewKey { .. });
                self.failed(vault, e);
                // A re-keyed vault waits for its keys: no backoff retries.
                rekeyed || self.halted().is_some() || lock(&self.gone).contains(&vault)
            }
        }
    }
}

/// Runs one vault: a pull (then push) on every poke, a push after edits
/// settle, and after a failure another try with backoff (even while the
/// stream is up and no poke comes).
async fn vault_worker(
    shared: Arc<Shared>,
    vault: Uuid,
    engine: Arc<dyn Engine>,
    pull_signal: Arc<Notify>,
    push_signal: Arc<Notify>,
) {
    let timing = shared.timing;
    let mut retry: Option<Duration> = None;
    loop {
        let wait = retry.unwrap_or(Duration::from_secs(86_400));
        let ok = tokio::select! {
            // Pulls first: a push never goes out on a base older than a poke.
            biased;
            _ = pull_signal.notified() => {
                shared.sync_vault(vault, engine.as_ref(), true).await
            }
            _ = push_signal.notified() => {
                // Wait for a quiet period: each new edit restarts it.
                let pulling = loop {
                    tokio::select! {
                        biased;
                        _ = pull_signal.notified() => break true,
                        _ = push_signal.notified() => continue,
                        _ = tokio::time::sleep(timing.push_quiet) => break false,
                    }
                };
                shared.sync_vault(vault, engine.as_ref(), pulling).await
            }
            _ = tokio::time::sleep(wait), if retry.is_some() => {
                shared.sync_vault(vault, engine.as_ref(), true).await
            }
        };
        retry = if ok {
            None
        } else {
            Some(match retry {
                None => timing.backoff_initial,
                Some(d) => (d * 2).min(timing.backoff_max),
            })
        };
    }
}

/// Why a stream session ended.
enum StreamEnd {
    /// Dropped or failed: reconnect after the backoff.
    Lost,
    /// The access token was refused: refresh and reconnect at once.
    TokenRefused,
    /// The server's directory is down (refresh answered 503
    /// `directory_unavailable`): reconnect after the backoff.
    DirectoryDown,
    /// Signed out or update required: stop.
    Halted,
}

async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
    let access = match shared.session.access().await {
        Ok(a) => a,
        Err(ClientError::SignedOut(_)) => {
            shared.halt(SyncState::SignedOut);
            return StreamEnd::Halted;
        }
        Err(ClientError::UpdateRequired(server)) => {
            shared.halt(SyncState::UpdateRequired { server });
            return StreamEnd::Halted;
        }
        Err(ClientError::DirectoryUnavailable) => return StreamEnd::DirectoryDown,
        Err(_) => return StreamEnd::Lost,
    };
    let url = shared.session.api().url().clone();
    let Ok(io) = connect(&url, shared.timing.ready_timeout).await else {
        return StreamEnd::Lost;
    };
    let Ok(request) = url.stream_url().into_client_request() else {
        return StreamEnd::Lost;
    };
    let handshake = timeout(
        shared.timing.ready_timeout,
        tokio_tungstenite::client_async(request, io),
    )
    .await;
    let mut ws = match handshake {
        Ok(Ok((ws, response))) => {
            let server = response
                .headers()
                .get(halo_server_api::API_VERSION_HEADER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<ApiVersion>().ok());
            if let Some(server) = server {
                if !halo_server_api::API_VERSION.is_compatible_with(server) {
                    shared.halt(SyncState::UpdateRequired { server });
                    return StreamEnd::Halted;
                }
            }
            ws
        }
        _ => return StreamEnd::Lost,
    };
    let auth = StreamAuth {
        access: access.to_string(),
    };
    let Ok(text) = serde_json::to_string(&auth) else {
        return StreamEnd::Lost;
    };
    if ws.send(Message::text(text)).await.is_err() {
        return StreamEnd::Lost;
    }
    let mut ready = false;
    let deadline = Instant::now() + shared.timing.ready_timeout;
    loop {
        // Even the server's pings count: silence this long means a dead socket.
        let until = if ready {
            Instant::now() + shared.timing.stream_idle
        } else {
            deadline
        };
        let next = match tokio::time::timeout_at(until, ws.next()).await {
            Ok(next) => next,
            Err(_) => return StreamEnd::Lost,
        };
        let text = match next {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return StreamEnd::Lost,
            Some(Ok(_)) => continue,
        };
        let Ok(event) = serde_json::from_str::<StreamEvent>(text.as_str()) else {
            continue;
        };
        match event {
            StreamEvent::Ready { .. } => {
                ready = true;
                *connected = true;
                shared.set_server_state(SyncState::Synced);
                // Catch up on anything missed while disconnected: the
                // records here, the member lists and keys in the observer.
                shared.pull_all();
                shared.observer.stream_ready();
            }
            StreamEvent::Changed { changed, .. } => shared.poke(changed),
            StreamEvent::PendingGrants { pending_grants } => shared.pending_grants(pending_grants),
            StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
            StreamEvent::MembersChanged { members_changed } => {
                shared.vault_event(members_changed, VaultEvent::MembersChanged)
            }
            StreamEvent::Rekeyed { rekeyed, key_id } => {
                // Pause first: the observer may supply the key right away.
                shared.await_key(rekeyed, key_id);
                shared.vault_event(rekeyed, VaultEvent::Rekeyed { key_id });
                shared.poke(rekeyed);
            }
            StreamEvent::RecoveryRequests { recovery_requests } => {
                shared.observer.recovery_requests(recovery_requests)
            }
            StreamEvent::RecoveryHolders { recovery_holders } => {
                shared.observer.recovery_holders(recovery_holders)
            }
            StreamEvent::PendingRecovers { pending_recovers } => {
                shared.pending_recovers(pending_recovers)
            }
            StreamEvent::RecoveryRequest { recovery_request } => {
                shared.observer.recovery_request(recovery_request)
            }
            StreamEvent::SignedOut { signed_out } => {
                if signed_out == SignOutReason::InvalidToken {
                    // The access token expired (or was never accepted): renew it.
                    return match shared.session.refresh_after(&access).await {
                        Ok(_) => StreamEnd::TokenRefused,
                        Err(ClientError::SignedOut(_)) => {
                            shared.halt(SyncState::SignedOut);
                            StreamEnd::Halted
                        }
                        Err(ClientError::DirectoryUnavailable) => StreamEnd::DirectoryDown,
                        Err(_) => StreamEnd::Lost,
                    };
                }
                let code = match signed_out {
                    SignOutReason::Disabled => ErrorCode::UserDisabled,
                    _ => ErrorCode::DeviceRevoked,
                };
                shared.session.mark_signed_out(Some(code)).await;
                shared.halt(SyncState::SignedOut);
                return StreamEnd::Halted;
            }
        }
    }
}

/// Keeps the stream up; while it is down, polls every vault and retries
/// with exponential backoff.
async fn stream_loop(shared: Arc<Shared>) {
    let timing = shared.timing;
    let mut backoff = timing.backoff_initial;
    let mut refused_in_a_row = 0;
    loop {
        if shared.halted().is_some() {
            return;
        }
        let mut connected = false;
        let end = stream_session(&shared, &mut connected).await;
        if connected {
            // A session that got going resets both counters.
            backoff = timing.backoff_initial;
            refused_in_a_row = 0;
        }
        match end {
            StreamEnd::Halted => return,
            StreamEnd::TokenRefused if refused_in_a_row < 3 => {
                refused_in_a_row += 1;
                continue;
            }
            StreamEnd::TokenRefused | StreamEnd::Lost | StreamEnd::DirectoryDown => {}
        }
        if shared.halted().is_some() {
            return;
        }
        shared.set_server_state(if matches!(end, StreamEnd::DirectoryDown) {
            SyncState::DirectoryUnavailable {
                host: shared.host.clone(),
            }
        } else {
            SyncState::Offline {
                host: shared.host.clone(),
            }
        });
        // Down: poll on schedule until the next reconnect attempt.
        let reconnect_at = Instant::now() + backoff;
        let mut next_poll = Instant::now();
        while next_poll < reconnect_at {
            sleep_until(next_poll).await;
            shared.pull_all();
            next_poll += timing.poll_interval;
        }
        sleep_until(reconnect_at).await;
        backoff = (backoff * 2).min(timing.backoff_max);
    }
}

/// Sync for one server and the vaults added to it. Dropping it (or
/// [`ServerSync::stop`]) stops every task.
pub struct ServerSync {
    shared: Arc<Shared>,
    stream: JoinHandle<()>,
}

impl ServerSync {
    /// Starts the stream on `runtime`. Vaults sync once added.
    pub fn start(
        runtime: &Handle,
        session: Arc<Session>,
        observer: Arc<dyn SyncObserver>,
        timing: Timing,
    ) -> ServerSync {
        let host = session.api().url().host().to_owned();
        let shared = Arc::new(Shared {
            session,
            observer,
            timing,
            runtime: runtime.clone(),
            host,
            workers: Mutex::new(HashMap::new()),
            halted: Mutex::new(None),
            server_state: Mutex::new(SyncState::Syncing),
            stream_state: Mutex::new(SyncState::Syncing),
            vault_states: Mutex::new(HashMap::new()),
            gone: Mutex::new(Vec::new()),
            awaiting_key: Mutex::new(HashMap::new()),
            repull: Mutex::new(HashSet::new()),
        });
        let stream = runtime.spawn({
            let shared = shared.clone();
            async move {
                let mut saves = shared.session.save_failed.clone();
                tokio::select! {
                    _ = stream_loop(shared.clone()) => {}
                    _ = async {
                        while saves.changed().await.is_ok() {
                            shared.report_server_state();
                        }
                    } => {}
                }
            }
        });
        ServerSync { shared, stream }
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.shared.session
    }

    /// Starts syncing `vault` through `engine`: a pull and push right away.
    /// Adding a vault again replaces its engine.
    pub fn add_vault(&self, vault: Uuid, engine: Arc<dyn Engine>) {
        lock(&self.shared.gone).retain(|v| *v != vault);
        lock(&self.shared.awaiting_key).remove(&vault);
        let pull = Arc::new(Notify::new());
        let push = Arc::new(Notify::new());
        let task = self.shared.runtime.spawn(vault_worker(
            self.shared.clone(),
            vault,
            engine.clone(),
            pull.clone(),
            push.clone(),
        ));
        pull.notify_one();
        if let Some(old) = lock(&self.shared.workers).insert(
            vault,
            Worker {
                engine,
                pull,
                push,
                task,
            },
        ) {
            old.task.abort();
        }
    }

    /// The engine now holds new keys for `vault` (its grant was fetched and
    /// opened): if the vault waits for a key generation ([`VaultEvent::Rekeyed`],
    /// [`VaultEvent::StaleKey`]) and [`Engine::holds_key`] says it has it, the
    /// vault's cursor is reset and it pulls from 0, then pushes. Harmless
    /// when the vault isn't waiting.
    pub fn keys_changed(&self, vault: Uuid) {
        if lock(&self.shared.awaiting_key).contains_key(&vault) {
            self.shared.poke(vault);
        }
    }

    /// Pulls `vault` again from cursor 0, then pushes: records the server held
    /// back before (a member's scope widened) are served now, and a cursor
    /// past them would never see them. Does nothing, and returns false, for a
    /// vault that isn't added (the request can't be kept); true once it is.
    pub fn repull(&self, vault: Uuid) -> bool {
        if lock(&self.shared.workers).contains_key(&vault) {
            lock(&self.shared.repull).insert(vault);
            self.shared.poke(vault);
            true
        } else {
            false
        }
    }

    /// Stops syncing `vault` (the local copy and its sync state stay).
    pub fn remove_vault(&self, vault: Uuid) {
        lock(&self.shared.awaiting_key).remove(&vault);
        if let Some(w) = lock(&self.shared.workers).remove(&vault) {
            w.task.abort();
        }
        lock(&self.shared.vault_states).remove(&vault);
    }

    pub fn vaults(&self) -> Vec<Uuid> {
        lock(&self.shared.workers).keys().copied().collect()
    }

    /// The engine syncing `vault`, if it is added.
    pub fn engine(&self, vault: Uuid) -> Option<Arc<dyn Engine>> {
        lock(&self.shared.workers)
            .get(&vault)
            .map(|w| w.engine.clone())
    }

    /// The vault's outbox changed: push once edits settle.
    pub fn local_change(&self, vault: Uuid) {
        if let Some(w) = lock(&self.shared.workers).get(&vault) {
            w.push.notify_one();
        }
    }

    /// Pull and push now (`None`: every vault).
    pub fn sync_now(&self, vault: Option<Uuid>) {
        match vault {
            Some(v) => self.shared.poke(v),
            None => self.shared.pull_all(),
        }
    }

    pub fn state(&self) -> SyncState {
        lock(&self.shared.server_state).clone()
    }

    /// The vault's state; `None` when it isn't added.
    pub fn vault_state(&self, vault: Uuid) -> Option<SyncState> {
        if !lock(&self.shared.workers).contains_key(&vault) {
            return None;
        }
        Some(
            lock(&self.shared.vault_states)
                .get(&vault)
                .cloned()
                .unwrap_or(SyncState::Syncing),
        )
    }

    /// Signed out or update required: nothing syncs until a new `ServerSync`.
    pub fn halted(&self) -> Option<SyncState> {
        self.shared.halted()
    }

    /// Stops the stream and every vault worker.
    pub fn stop(&self) {
        self.stream.abort();
        for (_, w) in lock(&self.shared.workers).drain() {
            w.task.abort();
        }
    }
}

impl Drop for ServerSync {
    fn drop(&mut self) {
        self.stop();
    }
}

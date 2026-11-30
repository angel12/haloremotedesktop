//! Shared server state handed to every handler and service.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use halo_server_api::{RequestState, SignOutReason, StreamEvent};
use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
use halo_server_ldap::Directory;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{Mutex, Notify, Semaphore};

use crate::signin::SignInGate;
use uuid::Uuid;

use crate::audit::ThrottleSummary;
use crate::hub::Hub;
use crate::{store, Clock, Config, DataDir, Db, StoreError};

/// What [`AppState::new`] is built from.
pub struct ServerParts {
    pub db: Db,
    pub config: Config,
    pub data_dir: DataDir,
    pub clock: Arc<dyn Clock>,
    /// `PasswordParams::DEFAULT` in production.
    pub password_params: PasswordParams,
    /// `/stream` ping interval; `api::stream::PING_INTERVAL` in production.
    pub ping_interval: Duration,
    /// The least a rotation may stage; `store::MIN_STAGED_BYTES` in production.
    pub min_staged_bytes: u64,
}

/// Cheap to clone; one per server.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    config: Config,
    data_dir: DataDir,
    clock: Arc<dyn Clock>,
    identity: Local,
    /// One permit per CPU: argon2 (19 MiB each) never runs more widely.
    hashing: Arc<Semaphore>,
    sign_in_gate: Arc<SignInGate>,
    hub: Arc<Hub>,
    ping_interval: Duration,
    min_staged_bytes: u64,
    /// The directory client (R9): `None` while the LDAP source is off.
    directory: RwLock<Option<Directory>>,
    /// Bumped by every [`AppState::set_directory`]: a sync run that started
    /// under an older one is stale.
    directory_generation: AtomicU64,
    /// Held for the whole of a directory sync run: runs never overlap.
    sync_guard: Mutex<()>,
    /// "Sync now": wakes the sync scheduler.
    sync_request: Notify,
    /// Set by a request that asks to apply a paused run anyway.
    sync_apply_anyway: AtomicBool,
    /// Wakes the audit tailer after an audit transaction commits.
    audit_written: Notify,
    /// Sign-in refusals per throttle key, summarised hourly.
    throttle_summary: ThrottleSummary,
}

impl AppState {
    pub fn new(parts: ServerParts) -> Result<AppState, AuthError> {
        let identity = Local::new(PasswordHasher::new(parts.password_params)?);
        Ok(AppState {
            inner: Arc::new(Inner {
                db: parts.db,
                config: parts.config,
                data_dir: parts.data_dir,
                clock: parts.clock,
                identity,
                hashing: Arc::new(Semaphore::new(
                    std::thread::available_parallelism().map_or(2, |n| n.get()),
                )),
                sign_in_gate: SignInGate::new(),
                hub: Hub::new(),
                ping_interval: parts.ping_interval,
                min_staged_bytes: parts.min_staged_bytes,
                directory: RwLock::new(None),
                directory_generation: AtomicU64::new(0),
                sync_guard: Mutex::new(()),
                sync_request: Notify::new(),
                sync_apply_anyway: AtomicBool::new(false),
                audit_written: Notify::new(),
                throttle_summary: ThrottleSummary::default(),
            }),
        })
    }

    pub fn db(&self) -> &Db {
        &self.inner.db
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    pub fn data_dir(&self) -> &DataDir {
        &self.inner.data_dir
    }

    /// Unix seconds from the server's clock.
    pub fn now(&self) -> i64 {
        self.inner.clock.now()
    }

    /// The local identity source (password hashing and TOTP checks). Its
    /// argon2 work is CPU- and memory-heavy: call it through
    /// [`with_hasher`](Self::with_hasher) or [`hash_password`](Self::hash_password)
    /// from async code.
    pub fn identity(&self) -> &Local {
        &self.inner.identity
    }

    /// Runs `f` (argon2 work) on tokio's blocking pool, at most one per CPU
    /// at a time; callers beyond that wait without holding a thread. Hold no
    /// database connection while calling this.
    pub async fn with_hasher<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Local) -> T + Send + 'static,
    ) -> Result<T, AuthError> {
        let permit = self
            .inner
            .hashing
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| AuthError::Hash(e.to_string()))?;
        let state = self.clone();
        let result = tokio::task::spawn_blocking(move || f(state.identity()))
            .await
            .map_err(|e| AuthError::Hash(e.to_string()));
        drop(permit);
        result
    }

    /// A new argon2id hash of `password`, through [`with_hasher`](Self::with_hasher).
    pub async fn hash_password(&self, password: &str) -> Result<String, AuthError> {
        let password = password.to_string();
        self.with_hasher(move |local| local.hasher().hash(&password))
            .await?
    }

    /// The directory client, if the LDAP source is enabled. A cheap clone
    /// out of the lock; never held across an await.
    pub fn directory(&self) -> Option<Directory> {
        match self.inner.directory.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Counts the directory client replacements (settings saves, reloads).
    pub fn directory_generation(&self) -> u64 {
        self.inner.directory_generation.load(Ordering::SeqCst)
    }

    /// Replaces the directory client (`None` turns the LDAP source off).
    pub fn set_directory(&self, directory: Option<Directory>) {
        self.inner
            .directory_generation
            .fetch_add(1, Ordering::SeqCst);
        match self.inner.directory.write() {
            Ok(mut guard) => *guard = directory,
            Err(poisoned) => *poisoned.into_inner() = directory,
        }
    }

    /// Rebuilds the directory client from the stored settings: `None` when
    /// they are missing, disabled or unusable (logged). The
    /// `HALO_LDAP_BIND_PASSWORD` environment variable overrides the stored
    /// bind password. Run at start and after every settings save.
    pub async fn reload_directory(&self) -> Result<(), StoreError> {
        let settings = self.db().run(|conn| store::get_ldap_settings(conn)).await?;
        let directory = settings.filter(|s| s.enabled).and_then(|mut settings| {
            if let Some(password) = std::env::var("HALO_LDAP_BIND_PASSWORD")
                .ok()
                .filter(|p| !p.is_empty())
            {
                settings.bind_password = password;
            }
            match Directory::new(settings) {
                Ok(directory) => Some(directory),
                Err(err) => {
                    tracing::warn!("LDAP settings unusable, directory sign-in is off: {err}");
                    None
                }
            }
        });
        self.set_directory(directory);
        Ok(())
    }

    /// Asks the directory sync task to run now (the LDAP page's "Sync now",
    /// or "Apply anyway" with `apply_anyway`, which skips the safety brake).
    /// Requests made while a run is in progress or before the task waits are
    /// remembered and run next.
    pub fn request_directory_sync(&self, apply_anyway: bool) {
        if apply_anyway {
            self.inner.sync_apply_anyway.store(true, Ordering::SeqCst);
        }
        self.inner.sync_request.notify_one();
    }

    /// Resolves when a sync was requested; the value is whether it asks to
    /// apply anyway. Used by the sync scheduler.
    pub(crate) async fn directory_sync_requested(&self) -> bool {
        self.inner.sync_request.notified().await;
        self.inner.sync_apply_anyway.swap(false, Ordering::SeqCst)
    }

    /// The guard a sync run holds while it runs.
    pub(crate) fn directory_sync_guard(&self) -> &Mutex<()> {
        &self.inner.sync_guard
    }

    /// Call after committing a transaction that appended audit events: wakes
    /// the [`crate::audit::Tailer`] to copy them to stdout. (It also polls
    /// every second, so a missed call only delays the copy.)
    pub fn audit_written(&self) {
        self.inner.audit_written.notify_one();
    }

    /// Resolves after [`audit_written`](Self::audit_written) (or at once if
    /// it was called since the last wait). Used by the tailer.
    pub(crate) async fn audit_notified(&self) {
        self.inner.audit_written.notified().await;
    }

    /// Sign-in refusals per throttle key, for the hourly `signin.throttled`.
    pub fn throttle_summary(&self) -> &ThrottleSummary {
        &self.inner.throttle_summary
    }

    /// Sign-in attempts in flight (see [`crate::signin`]).
    pub fn sign_in_gate(&self) -> &Arc<SignInGate> {
        &self.inner.sign_in_gate
    }

    /// The WebSocket hub.
    pub fn hub(&self) -> &Arc<Hub> {
        &self.inner.hub
    }

    pub fn ping_interval(&self) -> Duration {
        self.inner.ping_interval
    }

    /// The least a rotation may stage, whatever the vault's size.
    pub fn min_staged_bytes(&self) -> u64 {
        self.inner.min_staged_bytes
    }

    /// Sends `signed_out` to the device's open stream and closes it.
    pub fn device_signed_out(&self, device_id: Uuid, reason: SignOutReason) {
        self.inner.hub.sign_out_device(device_id, reason);
    }

    /// Sends `signed_out` to every open stream of the user and closes them.
    pub fn user_signed_out(&self, user_id: Uuid, reason: SignOutReason) {
        self.inner.hub.sign_out_user(user_id, reason);
    }

    /// Pokes the members' streams: the vault has records up to `seq`.
    pub fn vault_changed(&self, vault_id: Uuid, seq: u64, members: &[Uuid]) {
        self.inner.hub.notify_users(
            members,
            &StreamEvent::Changed {
                changed: vault_id,
                seq,
            },
        );
    }

    /// Tells the members' streams the vault's member list changed.
    pub fn members_changed(&self, vault_id: Uuid, members: &[Uuid]) {
        self.inner.hub.notify_users(
            members,
            &StreamEvent::MembersChanged {
                members_changed: vault_id,
            },
        );
    }

    /// Tells a vault's Managers its pending grants changed.
    pub fn pending_grants_changed(&self, vault_id: Uuid, managers: &[Uuid]) {
        self.inner.hub.notify_users(
            managers,
            &StreamEvent::PendingGrants {
                pending_grants: vault_id,
            },
        );
    }

    /// Tells the members' streams the vault was rekeyed to `key_id`.
    pub fn rekeyed(&self, vault_id: Uuid, key_id: u32, members: &[Uuid]) {
        self.inner.hub.notify_users(
            members,
            &StreamEvent::Rekeyed {
                rekeyed: vault_id,
                key_id,
            },
        );
    }

    /// Tells the members' streams the vault is gone.
    pub fn vault_gone(&self, vault_id: Uuid, members: &[Uuid]) {
        self.inner.hub.notify_users(
            members,
            &StreamEvent::VaultGone {
                vault_gone: vault_id,
            },
        );
    }

    /// Tells Recovery admins' streams the holders changed: `waiting` of them
    /// wait for a holder to share the seed. `holders` are the flagged users
    /// to tell (the caller leaves out whoever made the change).
    pub fn recovery_holders_changed(&self, holders: &[Uuid], waiting: u32) {
        self.inner.hub.notify_users(
            holders,
            &StreamEvent::RecoveryHolders {
                recovery_holders: waiting,
            },
        );
    }

    /// Tells the confirmed holders' streams how many recovery requests are
    /// open.
    pub fn recovery_requests_changed(&self, holders: &[Uuid], open: u32) {
        self.inner.hub.notify_users(
            holders,
            &StreamEvent::RecoveryRequests {
                recovery_requests: open,
            },
        );
    }

    /// Tells the requester's streams their recovery request was decided.
    pub fn recovery_request_decided(&self, user: Uuid, state: RequestState) {
        self.inner.hub.notify_users(
            &[user],
            &StreamEvent::RecoveryRequest {
                recovery_request: state,
            },
        );
    }

    /// Tells `users` (a vault's Managers, or the holders for a recoverable
    /// vault) the vault's pending recovers changed.
    pub fn pending_recovers_changed(&self, vault_id: Uuid, users: &[Uuid]) {
        self.inner.hub.notify_users(
            users,
            &StreamEvent::PendingRecovers {
                pending_recovers: vault_id,
            },
        );
    }

    /// `public_url` without a trailing slash.
    pub fn public_url(&self) -> &str {
        &self.inner.config.public_url
    }

    /// Whether the admin cookies get `Secure` and the `__Host-` prefix: when
    /// the server serves TLS itself, or `public_url` isn't plain-HTTP
    /// localhost ([`crate::web::session::secure_cookies`]).
    pub fn secure_cookies(&self) -> bool {
        self.inner.config.tls_cert.is_some()
            || crate::web::session::secure_cookies(self.public_url())
    }
}

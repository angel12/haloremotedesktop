//! Shared server state handed to every handler and service.

use std::sync::Arc;
use std::time::Duration;

use halo_server_api::{SignOutReason, StreamEvent};
use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
use tokio::sync::Semaphore;

use crate::signin::SignInGate;
use uuid::Uuid;

use crate::hub::Hub;
use crate::{Clock, Config, DataDir, Db};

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

    /// `public_url` without a trailing slash.
    pub fn public_url(&self) -> &str {
        &self.inner.config.public_url
    }
}

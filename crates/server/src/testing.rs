//! An in-process server for tests (feature `test-support`): a temp data
//! directory, cheap password hashing, a [`ManualClock`], and a real TCP
//! listener on `127.0.0.1:0`, serving the API and the web admin.
//!
//! ```ignore
//! let server = TestServer::start().await;
//! let ada = server.add_user("ada", "password-1").await;
//! let code = server.totp(&ada);
//! reqwest::Client::new().post(server.api("/auth/signin")) ...
//! ```

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::api::stream::PING_INTERVAL;
use crate::state::ServerParts;
use crate::{api, serve, store, web, AppState, Config, DataDir, Db, ManualClock, StoreError};

/// Where [`TestServer`]'s clock starts (2023-11-14).
pub const TEST_EPOCH: i64 = 1_700_000_000;

/// Pick a well-formed code outside all three accepted time steps.
pub fn wrong_totp(secret: &[u8], now: i64) -> String {
    (0..4)
        .map(|n| format!("{n:06}"))
        .find(|code| halo_server_auth::verify_totp(secret, code, now.try_into().unwrap()).is_none())
        .unwrap()
}

/// A user created directly in the store with password and TOTP set.
#[derive(Debug, Clone)]
pub struct TestUser {
    pub id: Uuid,
    pub username: String,
    pub password: String,
    pub totp_secret: TotpSecret,
}

pub struct TestServer {
    pub state: AppState,
    pub clock: Arc<ManualClock>,
    pub addr: SocketAddr,
    dir: tempfile::TempDir,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<std::io::Result<()>>>,
    app: axum::Router,
}

impl TestServer {
    /// Starts with the default config (`public_url = "http://localhost:8080"`).
    pub async fn start() -> TestServer {
        TestServer::start_with_config("").await
    }

    /// Starts with `config.toml` text. Panics on setup failure (tests only).
    pub async fn start_with_config(config_toml: &str) -> TestServer {
        TestServer::start_with(config_toml, PING_INTERVAL).await
    }

    /// Starts with `config.toml` text and a `/stream` ping interval.
    pub async fn start_with(config_toml: &str, ping_interval: Duration) -> TestServer {
        TestServer::start_with_parts(config_toml, ping_interval, crate::store::MIN_STAGED_BYTES)
            .await
    }

    /// Starts with the default config and a smaller floor for a rotation's
    /// staging cap, so a test can reach the cap without writing 256 MiB.
    pub async fn start_with_staging_floor(min_staged_bytes: u64) -> TestServer {
        TestServer::start_with_parts("", PING_INTERVAL, min_staged_bytes).await
    }

    async fn start_with_parts(
        config_toml: &str,
        ping_interval: Duration,
        min_staged_bytes: u64,
    ) -> TestServer {
        let dir = tempfile::tempdir().expect("temp dir");
        let data_dir = DataDir(dir.path().to_path_buf());
        let config = Config::parse(config_toml).expect("test config");
        let db = Db::open(&data_dir.db_path()).expect("open db");
        let clock = Arc::new(ManualClock::new(TEST_EPOCH));
        let state = AppState::new(ServerParts {
            db,
            config,
            data_dir,
            clock: clock.clone(),
            password_params: PasswordParams::INSECURE_FOR_TESTS,
            ping_interval,
            min_staged_bytes,
        })
        .expect("state");
        serve::record_start(&state).await.expect("server.started");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (tx, rx) = oneshot::channel();
        let app = api::app_with(state.clone(), web::router());
        let task = tokio::spawn(serve::serve_on(listener, app.clone(), async {
            let _ = rx.await;
        }));
        TestServer {
            state,
            clock,
            addr,
            dir,
            shutdown: Some(tx),
            task: Some(task),
            app,
        }
    }

    /// Stops answering (connections are refused) but keeps the state, so
    /// [`TestServer::resume`] brings the same server back on the same address.
    pub async fn pause(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    /// Answers again on the address it had before [`TestServer::pause`].
    pub async fn resume(&mut self) {
        let listener = tokio::net::TcpListener::bind(self.addr)
            .await
            .expect("rebind");
        let (tx, rx) = oneshot::channel();
        self.task = Some(tokio::spawn(serve::serve_on(
            listener,
            self.app.clone(),
            async {
                let _ = rx.await;
            },
        )));
        self.shutdown = Some(tx);
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `http://127.0.0.1:<port>/api/v1<path>`.
    pub fn api(&self, path: &str) -> String {
        format!("http://{}/api/v1{path}", self.addr)
    }

    /// `ws://127.0.0.1:<port>/api/v1/stream`.
    pub fn stream_url(&self) -> String {
        format!("ws://{}/api/v1/stream", self.addr)
    }

    pub fn data_dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// Creates a user with a password and a fresh TOTP secret, as if the
    /// invite had been completed.
    pub async fn add_user(&self, username: &str, password: &str) -> TestUser {
        self.add_user_with(username, password, false).await
    }

    pub async fn add_admin(&self, username: &str, password: &str) -> TestUser {
        self.add_user_with(username, password, true).await
    }

    async fn add_user_with(&self, username: &str, password: &str, admin: bool) -> TestUser {
        let secret = TotpSecret::generate();
        let hash = self.state.hash_password(password).await.expect("hash");
        let (name, bytes, now) = (
            username.to_string(),
            secret.as_bytes().to_vec(),
            self.state.now(),
        );
        let id = self
            .state
            .db()
            .run(move |conn| -> Result<Uuid, StoreError> {
                let user = store::create_user(conn, &name, admin, now)?;
                store::set_credentials(conn, user.id, Some(&hash), Some(&bytes))?;
                Ok(user.id)
            })
            .await
            .expect("add user");
        TestUser {
            id,
            username: username.to_string(),
            password: password.to_string(),
            totp_secret: secret,
        }
    }

    /// A TOTP code the server accepts now: the oldest of the three steps it
    /// takes (the one before, the current one, the one after) that is newer
    /// than the user's last accepted code, since each code works once. If a
    /// user signed in three times within one 30-second step, this moves the
    /// [`ManualClock`] on by 30 seconds to free a code.
    pub fn totp(&self, user: &TestUser) -> String {
        let id = user.id;
        let last = self
            .state
            .db()
            .run_blocking(|conn| store::user_secrets(conn, id))
            .ok()
            .flatten()
            .and_then(|secrets| secrets.totp_last_step);
        let step = loop {
            let now = u64::try_from(self.state.now()).unwrap_or(0) / TOTP_STEP_SECS;
            let usable = [now - 1, now, now + 1]
                .into_iter()
                .find(|step| last.is_none_or(|last| *step > last));
            match usable {
                Some(step) => break step,
                None => self.clock.advance(TOTP_STEP_SECS as i64),
            }
        };
        format!(
            "{:06}",
            totp_at(user.totp_secret.as_bytes(), step * TOTP_STEP_SECS)
        )
    }

    /// Stops the server and waits for it.
    pub async fn stop(mut self) {
        self.pause().await;
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

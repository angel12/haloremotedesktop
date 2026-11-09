//! TEST-ONLY Halo server for the app's UI tests (spec 2026-11-08 §7).
//!
//! A real `halo-server` (system clock, default password hashing) in a
//! temporary data folder, listening on `127.0.0.1` only, seeded with one
//! user whose password and TOTP secret are fixed and public:
//!
//! | | |
//! |---|---|
//! | username | [`USERNAME`] (`ada`) |
//! | password | [`PASSWORD`] (`halo-test-password`) |
//! | TOTP secret (base32) | [`TOTP_SECRET_BASE32`] |
//!
//! UI tests get a six-digit code from the **code port** (the API port + 1):
//! every connection receives a code and a newline, then is closed
//! (`nc 127.0.0.1 8788`). The server accepts each code only once, so the
//! port hands out only a code the server hasn't accepted yet: when the
//! current one was used, it waits for the next 30-second step (up to 30 s).
//! **Read the port again for every sign-in** (and every password change).
//! Computing codes from the secret (RFC 6238, HMAC-SHA1, 30-second steps,
//! 6 digits) works too, with the same once-per-step rule.
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use halo_server::state::ServerParts;
use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const USERNAME: &str = "ada";
pub const PASSWORD: &str = "halo-test-password";
/// 20 bytes: "Halo test TOTP key!!".
pub const TOTP_SECRET_BASE32: &str = "JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB";
/// The API port when none is given (`--port`, or `HALO_TEST_SERVER_PORT`).
pub const DEFAULT_PORT: u16 = 8787;

/// Why the server couldn't start.
#[derive(Debug)]
pub struct StartError(pub String);

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StartError {}

fn fail(what: &str) -> impl Fn(String) -> StartError + '_ {
    move |e| StartError(format!("{what}: {e}"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn code_at(step: u64) -> String {
    let secret = TotpSecret::from_base32(TOTP_SECRET_BASE32).map(|s| s.as_bytes().to_vec());
    format!(
        "{:06}",
        totp_at(&secret.unwrap_or_default(), step * TOTP_STEP_SECS)
    )
}

/// A code for [`USERNAME`] that the server hasn't accepted yet: the current
/// step's, or (when that one was used) the next step's, after waiting for it.
pub async fn next_code(state: &AppState) -> String {
    let last = state
        .db()
        .run(|conn| -> Result<Option<u64>, halo_server::StoreError> {
            Ok(store::user_secrets_by_name(conn, USERNAME)?.and_then(|s| s.totp_last_step))
        })
        .await
        .ok()
        .flatten();
    let mut step = now_secs() / TOTP_STEP_SECS;
    if last.is_some_and(|used| step <= used) {
        step = last.unwrap_or(step) + 1;
        let wait = (step * TOTP_STEP_SECS).saturating_sub(now_secs());
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    code_at(step)
}

/// A running test server. Dropping it stops both ports and deletes its data.
pub struct TestHaloServer {
    pub api: SocketAddr,
    pub codes: SocketAddr,
    pub state: AppState,
    tasks: Vec<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl TestHaloServer {
    /// Starts on `127.0.0.1:port` (0 = any) with the code port right above
    /// it (any free port when `port` is 0).
    pub async fn start(port: u16) -> Result<TestHaloServer, StartError> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| fail("bind the API port")(e.to_string()))?;
        let api_addr = listener
            .local_addr()
            .map_err(|e| fail("API port")(e.to_string()))?;
        let code_port = if port == 0 { 0 } else { port.saturating_add(1) };
        let codes = TcpListener::bind(("127.0.0.1", code_port))
            .await
            .map_err(|e| fail("bind the code port")(e.to_string()))?;
        let codes_addr = codes
            .local_addr()
            .map_err(|e| fail("code port")(e.to_string()))?;

        let dir = tempfile::tempdir().map_err(|e| fail("temp dir")(e.to_string()))?;
        let data_dir = DataDir(dir.path().to_path_buf());
        let config = Config::parse(&format!("public_url = \"http://{api_addr}\"\n"))
            .map_err(|e| fail("config")(e.to_string()))?;
        let db = Db::open(&data_dir.db_path()).map_err(|e| fail("database")(e.to_string()))?;
        let state = AppState::new(ServerParts {
            db,
            config,
            data_dir,
            clock: Arc::new(SystemClock),
            password_params: PasswordParams::DEFAULT,
            ping_interval: Duration::from_secs(30),
        })
        .map_err(|e| fail("server state")(e.to_string()))?;
        seed(&state).await?;

        let app = api::app(state.clone());
        let server = tokio::spawn(async move {
            let _ = serve::serve_on(listener, app, std::future::pending()).await;
        });
        let code_state = state.clone();
        let code_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = codes.accept().await {
                let state = code_state.clone();
                tokio::spawn(async move {
                    let code = next_code(&state).await;
                    let _ = stream.write_all(format!("{code}\n").as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Ok(TestHaloServer {
            api: api_addr,
            codes: codes_addr,
            state,
            tasks: vec![server, code_task],
            _dir: dir,
        })
    }

    /// `http://127.0.0.1:<port>`: the URL to sign in with.
    pub fn url(&self) -> String {
        format!("http://{}", self.api)
    }
}

impl Drop for TestHaloServer {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

async fn seed(state: &AppState) -> Result<(), StartError> {
    let hash = state
        .identity()
        .hasher()
        .hash(PASSWORD)
        .map_err(|e| fail("hash")(e.to_string()))?;
    let secret = TotpSecret::from_base32(TOTP_SECRET_BASE32)
        .map_err(|e| fail("TOTP secret")(e.to_string()))?
        .as_bytes()
        .to_vec();
    let now = state.now();
    state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            let user = store::create_user(conn, USERNAME, false, now)?;
            store::set_credentials(conn, user.id, Some(&hash), Some(&secret))?;
            Ok(())
        })
        .await
        .map_err(|e| fail("seed the user")(e.to_string()))
}

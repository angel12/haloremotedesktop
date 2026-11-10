//! TEST-ONLY Halo server for the app's UI tests (spec 2026-11-08 §7, and the
//! shared-vault slice 3 spec §10).
//!
//! A real `halo-server` (system clock, default password hashing) in a
//! temporary data folder, listening on `127.0.0.1` only, seeded with three
//! users whose password, TOTP secret and passphrase are fixed and public:
//!
//! | | |
//! |---|---|
//! | usernames | [`USERNAMES`]: [`USERNAME`] (`ada`, the user the app signs in as), [`BEA`] (`bea`), [`CY`] (`cy`) |
//! | password (all three) | [`PASSWORD`] (`halo-test-password`) |
//! | TOTP secret (all three, base32) | [`TOTP_SECRET_BASE32`] |
//! | key pair of `bea` and `cy` | made by `create_user_keys` with [`PASSPHRASE`] (`halo-test-passphrase`) and the app's default Argon2 parameters (`KdfParams::DEFAULT`), so they show up in `GET /users` and can be added to vaults; their Recovery Keys are discarded |
//! | key pair of `ada` | none: the app creates it on first sign-in |
//!
//! UI tests get a six-digit code from the **code port** (the API port + 1):
//! every connection receives a code and a newline, then is closed
//! (`nc 127.0.0.1 8788`). The server accepts a code only once per user (it
//! stores the last accepted 30-second step for each user), so the port hands
//! out a code for a step that is later than the last step accepted for **any**
//! of the three users: a code that is unused for all of them, whoever signs
//! in next. When the current step isn't past all of those, it waits for the
//! next step (up to 30 s per sign-in; three sign-ins one after another take up
//! to a minute). This is deliberately simple, and a code never depends on
//! which user will use it. **Read the port again for every sign-in** (and every
//! password change). Computing codes from the secret (RFC 6238, HMAC-SHA1,
//! 30-second steps, 6 digits) works too, with the same once-per-step rule per user.
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use halo_core_vault::{create_user_keys, KdfParams};
use halo_server::state::ServerParts;
use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// The user the app signs in as; has no key pair.
pub const USERNAME: &str = "ada";
/// A second user with a key pair.
pub const BEA: &str = "bea";
/// A third user with a key pair.
pub const CY: &str = "cy";
/// All seeded users, `ada` first.
pub const USERNAMES: [&str; 3] = [USERNAME, BEA, CY];
/// The passphrase that opens the wrapped key pair of [`BEA`] and [`CY`].
pub const PASSPHRASE: &str = "halo-test-passphrase";
/// The password of every seeded user.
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

/// A code that is unused for every seeded user: the current step's, or, when
/// that step isn't later than the last one any of them used, the step after
/// the latest used one, after waiting for it.
pub async fn next_code(state: &AppState) -> String {
    let last = state
        .db()
        .run(|conn| -> Result<Option<u64>, halo_server::StoreError> {
            let mut latest = None;
            for name in USERNAMES {
                let step = store::user_secrets_by_name(conn, name)?.and_then(|s| s.totp_last_step);
                latest = latest.max(step);
            }
            Ok(latest)
        })
        .await
        .ok()
        .flatten();
    let mut step = now_secs() / TOTP_STEP_SECS;
    if let Some(used) = last.filter(|used| step <= *used) {
        step = used + 1;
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
            min_staged_bytes: halo_server::store::MIN_STAGED_BYTES,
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
    // Two Argon2 derivations each at the real cost: off the async threads.
    let mut pairs = Vec::new();
    for name in [BEA, CY] {
        let keys = tokio::task::spawn_blocking(|| create_user_keys(PASSPHRASE, KdfParams::DEFAULT))
            .await
            .map_err(|e| fail("key pair")(e.to_string()))?
            .map_err(|e| fail("key pair")(e.to_string()))?;
        pairs.push((name, keys));
    }
    let now = state.now();
    state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            for name in USERNAMES {
                let user = store::create_user(conn, name, false, now)?;
                store::set_credentials(conn, user.id, Some(&hash), Some(&secret))?;
                if let Some((_, keys)) = pairs.iter().find(|(n, _)| *n == name) {
                    let public = keys.keys.public();
                    let stored = store::StoredKeyPair {
                        public_x25519: public.x25519.to_vec(),
                        public_ed25519: public.ed25519.to_vec(),
                        wrapped_by_passphrase: keys.wrapped_by_passphrase.clone(),
                        wrapped_by_recovery: keys.wrapped_by_recovery.clone(),
                        updated_at: now,
                    };
                    store::insert_key_pair(conn, user.id, &stored, now)?;
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| fail("seed the users")(e.to_string()))
}

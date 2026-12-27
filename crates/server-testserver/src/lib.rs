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
//! | recovery key | made from [`RECOVERY_SEED`] (`[0x5a; 32]`); `cy` is a confirmed Recovery admin holding the seed sealed to their key; [`break_glass_code`] is its code |
//! | key pair of `ada` | none: the app creates it on first sign-in |
//!
//! UI tests get a six-digit code from the **code port** (the API port + 1):
//! every connection receives a code and a newline, then is closed
//! (`nc 127.0.0.1 8788`). The server accepts a code only once per user (it
//! stores the last accepted 30-second step for each user), so the port hands
//! out a code for a step that is later than the last step accepted for **any**
//! of the three users: a code that is unused for all of them, whoever signs
//! in next. The server takes codes one step either side of its clock, so a
//! second code comes at once, from the next step; a third in the same step
//! waits for the clock (up to 30 s). This is deliberately simple, and a code
//! never depends on which user will use it. **Read the port again for every sign-in** (and every
//! password change). Computing codes from the secret (RFC 6238, HMAC-SHA1,
//! 30-second steps, 6 digits) works too, with the same once-per-step rule per user.
//!
//! # Directory
//!
//! Beside the Halo server runs an in-process LDAP test server
//! (`halo-ldap-testserver`: Active Directory profile, seeded, StartTLS with a
//! throwaway CA) for the life of [`TestHaloServer`], at [`TestHaloServer::ldap_url`]
//! (`ldap://localhost:<port>`). The server's LDAP settings are stored and
//! loaded before it serves: Active Directory preset, that URL, the CA
//! certificate, the service account, user base `ou=people,dc=halo,dc=test`,
//! group base `ou=groups,dc=halo,dc=test`, required group `halo-users`, admin
//! group `halo-admins`, automatic provisioning, Require TOTP on, enabled. The
//! directory users are [`DIRECTORY_USERNAMES`] (`dana`, `eli`, `fay`), all with
//! password [`DIRECTORY_PASSWORD`] (`directory-pass`); `fay` is an admin there.
//! `HALO_LDAP_BIND_PASSWORD` would override the service password the server
//! binds with, so [`TestHaloServer::start`] fails when it is set (unset it); the
//! library never changes the environment. No background directory sync runs (the scheduler belongs to the production
//! `serve::run`, which the test server doesn't use).
//!
//! A directory user has no TOTP secret until the first sign-in, which answers
//! `totp_enrolment_required` with a random secret. The UI test can't read the
//! QR code, so the code port has an optional second protocol:
//!
//! * A client that sends nothing (the connection stays quiet for 1 s)
//!   gets today's answer: a code unused for all of the three local users.
//! * A client that sends one line, a username (`dana\n`), gets a six-digit
//!   code and a newline for that user: from the user's stored secret if the
//!   user has enrolled, otherwise from the secret of the user's pending
//!   enrolment (the one the last `totp_enrolment_required` answer carried).
//!   The code is for the first step later than the last one that user used,
//!   waiting if that is more than one step ahead (up to 30 s). A user with neither gets
//!   `ERR no secret for <name>\n`; a name that isn't a known user gets
//!   `ERR unknown user\n`. Names match without regard to case. A name
//!   without a newline counts once the connection has been quiet for 1 s.
//!
//! So an enrolment is: sign in (answer `totp_enrolment_required`), connect to
//! the code port and send `dana\n`, then `POST /auth/signin/enrol` with the
//! code. Later sign-ins send `dana\n` again and use the new code (a code works
//! once, and the enrolment's code counts as used).
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use halo_core_vault::{create_user_keys, seal_recovery_seed, KdfParams, RecoverySeed};
use halo_ldap_testserver::{Directory, LdapTestServer, Profile, TestCa, SERVICE_PASSWORD};
use halo_server::state::ServerParts;
use halo_server::store::recovery as recovery_store;
use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
use halo_server_ldap::{LdapSettings, Preset, Provisioning};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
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
/// The directory users (`dana`, `eli`, `fay`).
pub const DIRECTORY_USERNAMES: [&str; 3] = ["dana", "eli", "fay"];
/// The password of every directory user.
pub const DIRECTORY_PASSWORD: &str = halo_ldap_testserver::SEED_PASSWORD;
/// The passphrase that opens the wrapped key pair of [`BEA`] and [`CY`].
pub const PASSPHRASE: &str = "halo-test-passphrase";
/// The password of every seeded user.
pub const PASSWORD: &str = "halo-test-password";
/// 20 bytes: "Halo test TOTP key!!".
pub const TOTP_SECRET_BASE32: &str = "JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB";
/// The recovery seed the server's recovery key derives from (all `0x5a`):
/// `cy` is a confirmed Recovery admin holding it.
pub const RECOVERY_SEED: [u8; 32] = [0x5a; 32];

/// The break-glass code of [`RECOVERY_SEED`] (11 groups of 5 characters).
pub fn break_glass_code() -> String {
    RecoverySeed::from_bytes(&RECOVERY_SEED)
        .expect("a fixed 32-byte seed is always valid")
        .break_glass_code()
        .to_string()
}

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
    code_with(&secret.unwrap_or_default(), step)
}

fn code_with(secret: &[u8], step: u64) -> String {
    format!("{:06}", totp_at(secret, step * TOTP_STEP_SECS))
}

/// The step to use: the current one, or, when that isn't later than the last
/// used one, the one after it. The server accepts the next step's code already,
/// so this only waits when the step is further ahead than that.
async fn unused_step(last: Option<u64>) -> u64 {
    let now = now_secs();
    let step = last.map_or(0, |used| used + 1).max(now / TOTP_STEP_SECS);
    let wait = ((step - 1) * TOTP_STEP_SECS).saturating_sub(now);
    tokio::time::sleep(Duration::from_secs(wait)).await;
    step
}

/// A code that is unused for every seeded user: the current step's, or, when
/// that step isn't later than the last one any of them used, the step after
/// the latest used one (see [`unused_step`]).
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
    code_at(unused_step(last).await)
}

/// A user's TOTP secret and the last step they used.
type Secret = (Vec<u8>, Option<u64>);

/// A code for one user's own secret (stored, else pending enrolment), unused
/// by that user; `Err` is the text after `ERR `. Names match without regard
/// to case, as at sign-in (the username column is `COLLATE NOCASE`).
pub async fn next_code_for(state: &AppState, name: &str) -> Result<String, String> {
    let name = name.trim().to_owned();
    let name_for_error = name.clone();
    let now = state.now();
    let found = state
        .db()
        .run(
            move |conn| -> Result<Result<Secret, bool>, halo_server::StoreError> {
                let Some(user) = store::user_secrets_by_name(conn, &name)? else {
                    return Ok(Err(false));
                };
                if let Some(secret) = user.totp_secret {
                    return Ok(Ok((secret, user.totp_last_step)));
                }
                let pending = store::pending_enrolment_secret(conn, user.user.id, now)?;
                Ok(pending.map(|secret| (secret, None)).ok_or(true))
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    match found {
        Ok((secret, last)) => Ok(code_with(&secret, unused_step(last).await)),
        Err(false) => Err("unknown user".to_owned()),
        Err(true) => Err(format!("no secret for {}", name_for_error)),
    }
}

/// Serves one code-port connection (see the crate doc).
async fn answer(state: AppState, stream: tokio::net::TcpStream) {
    // Read what the client sends for up to a second. Partial data at the end
    // of the wait (no newline yet) is taken as the name; a client that sent
    // nothing gets the answer for the local users.
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(1), reader.read_until(b'\n', &mut line)).await;
    let text = String::from_utf8_lossy(&line);
    let name = Some(text.trim().to_owned()).filter(|l| !l.is_empty());
    let reply = match name {
        None => next_code(&state).await,
        Some(name) => match next_code_for(&state, &name).await {
            Ok(code) => code,
            Err(e) => format!("ERR {e}"),
        },
    };
    let mut stream = reader.into_inner();
    let _ = stream.write_all(format!("{reply}\n").as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// A running test server. Dropping it stops both ports and deletes its data.
pub struct TestHaloServer {
    pub api: SocketAddr,
    pub codes: SocketAddr,
    pub state: AppState,
    ldap: LdapTestServer,
    tasks: Vec<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl TestHaloServer {
    /// Starts on `127.0.0.1:port` (0 = any) with the code port right above
    /// it (any free port when `port` is 0).
    pub async fn start(port: u16) -> Result<TestHaloServer, StartError> {
        let (listener, codes) = Self::bind_ports(port)
            .await
            .map_err(|(what, error)| fail(what)(error.to_string()))?;
        Self::start_on(listener, codes).await
    }

    async fn bind_ports(
        port: u16,
    ) -> Result<(TcpListener, TcpListener), (&'static str, std::io::Error)> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| ("bind the API port", e))?;
        let code_port = if port == 0 { 0 } else { port.saturating_add(1) };
        let codes = TcpListener::bind(("127.0.0.1", code_port))
            .await
            .map_err(|e| ("bind the code port", e))?;
        Ok((listener, codes))
    }

    async fn start_on(listener: TcpListener, codes: TcpListener) -> Result<Self, StartError> {
        let api_addr = listener
            .local_addr()
            .map_err(|e| fail("API port")(e.to_string()))?;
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
        if std::env::var("HALO_LDAP_BIND_PASSWORD").is_ok_and(|p| !p.is_empty()) {
            return Err(StartError(
                "HALO_LDAP_BIND_PASSWORD is set and would override the test directory's \
                 service password: unset it"
                    .into(),
            ));
        }
        let ldap = start_directory(&state).await?;

        let app = api::app(state.clone());
        let server = tokio::spawn(async move {
            let _ = serve::serve_on(listener, app, std::future::pending()).await;
        });
        let code_state = state.clone();
        let code_task = tokio::spawn(async move {
            while let Ok((stream, _)) = codes.accept().await {
                tokio::spawn(answer(code_state.clone(), stream));
            }
        });
        Ok(TestHaloServer {
            api: api_addr,
            codes: codes_addr,
            state,
            ldap,
            tasks: vec![server, code_task],
            _dir: dir,
        })
    }

    /// The directory's URL (`ldap://localhost:<port>`, StartTLS).
    pub fn ldap_url(&self) -> String {
        self.ldap.url()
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

/// Starts the directory and stores and loads the server's LDAP settings.
async fn start_directory(state: &AppState) -> Result<LdapTestServer, StartError> {
    let dir = Directory::seeded(Profile::ActiveDirectory);
    let ca = TestCa::new();
    let ldap = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
        .await
        .map_err(|e| fail("start the directory")(e.to_string()))?;
    let base = dir.base_dn();
    let mut settings = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    settings.enabled = true;
    settings.urls = vec![ldap.url()];
    settings.custom_ca_pem = Some(ca.cert_pem());
    settings.bind_dn = dir.service_dn();
    settings.bind_password = SERVICE_PASSWORD.to_string();
    settings.user_base = format!("ou=people,{base}");
    settings.group_base = format!("ou=groups,{base}");
    settings.required_group = Some(format!("cn=halo-users,ou=groups,{base}"));
    settings.admin_group = Some(format!("cn=halo-admins,ou=groups,{base}"));
    settings.provisioning = Provisioning::Automatic;
    settings.require_totp = true;
    state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &settings))
        .await
        .map_err(|e| fail("store the LDAP settings")(e.to_string()))?;
    state
        .reload_directory()
        .await
        .map_err(|e| fail("load the directory")(e.to_string()))?;
    Ok(ldap)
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
            let mut cy_keys = None;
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
                    if name == CY {
                        cy_keys = Some((user.id, public));
                    }
                }
            }
            if let Some((cy_id, cy_public)) = cy_keys {
                let seed = RecoverySeed::from_bytes(&RECOVERY_SEED)
                    .map_err(|_| halo_server::StoreError::InvalidSetting("recovery seed"))?;
                let sealed = seal_recovery_seed(&cy_public, cy_id, &seed)
                    .map_err(|_| halo_server::StoreError::InvalidSetting("recovery seed"))?;
                let recovery_public = seed.key_pair().public();
                let recovery_public = halo_vault_log::PublicKeys {
                    x25519: recovery_public.x25519,
                    ed25519: recovery_public.ed25519,
                };
                let key_id = recovery_store::insert_first_key(conn, &recovery_public, cy_id, now)?
                    .ok_or_else(|| {
                        halo_server::StoreError::InvalidSetting("recovery key exists")
                    })?;
                store::set_recovery_admin(conn, cy_id, true)?;
                recovery_store::flag_holder(conn, cy_id, None, now)?;
                recovery_store::share_seed(conn, cy_id, &sealed, key_id, cy_id, now)?;
            }
            Ok(())
        })
        .await
        .map_err(|e| fail("seed the users")(e.to_string()))
}

#[tokio::test]
async fn a_fixed_port_gets_the_code_port_above_it() {
    for _ in 0..10 {
        let probe = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = probe.local_addr().unwrap().port();
        if port == u16::MAX {
            continue;
        }
        drop(probe);
        let (listener, codes) = match TestHaloServer::bind_ports(port).await {
            Ok(ports) => ports,
            Err((_, error)) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err((what, error)) => panic!("{what}: {error}"),
        };
        let server = TestHaloServer::start_on(listener, codes).await.unwrap();
        assert_eq!(server.api.port(), port);
        assert_eq!(server.codes.port(), port + 1);
        assert_eq!(server.url(), format!("http://127.0.0.1:{port}"));
        return;
    }
    panic!("could not bind adjacent loopback ports in 10 attempts");
}

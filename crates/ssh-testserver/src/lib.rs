//! A scriptable SSH server for tests. TEST-ONLY: accepts fixed passwords and
//! keys, echoes whatever it receives, and never touches the real system.
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::RngCore;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

/// A user the server accepts. Combine the constructors' fields as needed.
#[derive(Debug, Clone, Default)]
pub struct TestUser {
    pub name: String,
    pub password: Option<String>,
    /// Refuse the `password` method; accept the password only through
    /// keyboard-interactive, as a single non-echoing "Password: " prompt.
    pub kbd_only: bool,
    /// Keyboard-interactive asks for "Password: " and then "Code: " (echoed)
    /// in one round, and the `password` method is refused.
    pub otp: Option<String>,
    pub key: Option<PublicKey>,
}

impl TestUser {
    pub fn password(name: &str, password: &str) -> Self {
        Self {
            name: name.into(),
            password: Some(password.into()),
            ..Self::default()
        }
    }

    pub fn kbd_only(name: &str, password: &str) -> Self {
        Self {
            kbd_only: true,
            ..Self::password(name, password)
        }
    }

    pub fn otp(name: &str, password: &str, code: &str) -> Self {
        Self {
            otp: Some(code.into()),
            ..Self::password(name, password)
        }
    }

    pub fn key(name: &str, key: PublicKey) -> Self {
        Self {
            name: name.into(),
            key: Some(key),
            ..Self::default()
        }
    }
}

/// What the server saw, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerLog {
    /// TCP connections accepted while accepting was on.
    pub connections: u32,
    /// Terminal types from PTY requests.
    pub terms: Vec<String>,
    /// `(cols, rows)` from PTY requests and window changes, in order.
    pub sizes: Vec<(u32, u32)>,
    /// Every byte received on session channels.
    pub received: Vec<u8>,
}

struct State {
    users: Vec<TestUser>,
    host_key: Mutex<PrivateKey>,
    accepting: AtomicBool,
    reply_to_shell: AtomicBool,
    greeting: Mutex<Vec<u8>>,
    sessions: Mutex<Vec<AbortHandle>>,
    log: Mutex<ServerLog>,
}

pub struct TestServer {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

/// A random Ed25519 key, for host keys and test users.
pub fn random_key() -> PrivateKey {
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(seed.as_mut());
    PrivateKey::from(Ed25519Keypair::from_seed(&seed))
}

impl TestServer {
    /// Replaces the `welcome` line a shell starts with (screenshots show a made-up session).
    pub fn set_greeting(&self, greeting: impl Into<Vec<u8>>) {
        *lock(&self.state.greeting) = greeting.into();
    }

    /// Keeps the session alive but withholds the shell acknowledgement and greeting.
    pub fn stall_shell(&self) {
        self.state.reply_to_shell.store(false, Ordering::SeqCst);
    }

    /// Starts on `127.0.0.1` with a random free port.
    pub async fn start(users: Vec<TestUser>) -> TestServer {
        Self::start_on("127.0.0.1:0", users)
            .await
            .expect("bind a local port")
    }

    pub async fn start_on(addr: &str, users: Vec<TestUser>) -> std::io::Result<TestServer> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            users,
            host_key: Mutex::new(random_key()),
            accepting: AtomicBool::new(true),
            reply_to_shell: AtomicBool::new(true),
            greeting: Mutex::new(b"welcome\r\n".to_vec()),
            sessions: Mutex::new(Vec::new()),
            log: Mutex::new(ServerLog::default()),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if !accept_state.accepting.load(Ordering::SeqCst) {
                    drop(stream);
                    continue;
                }
                lock(&accept_state.log).connections += 1;
                // russh runs the session on its own task, so the socket goes
                // through a pipe this server can cut to simulate a lost network.
                let (ours, theirs) = tokio::io::duplex(64 * 1024);
                let pipe = tokio::spawn(async move {
                    let (mut tcp, mut ours) = (stream, ours);
                    let _ = tokio::io::copy_bidirectional(&mut tcp, &mut ours).await;
                });
                run_session(&accept_state, theirs);
                lock(&accept_state.sessions).push(pipe.abort_handle());
            }
        })
        .abort_handle();
        Ok(TestServer {
            port,
            state,
            accept_loop,
        })
    }

    /// Serves one SSH connection over `stream`, bypassing TCP and the pipe.
    /// Like any stock russh server, it reads nothing from `stream` while one
    /// of its writes is blocked. Not counted in [`ServerLog::connections`].
    pub fn serve<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        run_session(&self.state, stream);
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn host_key(&self) -> PublicKey {
        lock(&self.state.host_key).public_key().clone()
    }

    /// New connections see a new host key; returns it.
    pub fn rotate_host_key(&self) -> PublicKey {
        let key = random_key();
        let public = key.public_key().clone();
        *lock(&self.state.host_key) = key;
        public
    }

    /// When off, new TCP connections are closed straight away.
    pub fn set_accepting(&self, accepting: bool) {
        self.state.accepting.store(accepting, Ordering::SeqCst);
    }

    /// Cuts every live connection: clients see their TCP stream end.
    pub fn drop_connections(&self) {
        for session in lock(&self.state.sessions).drain(..) {
            session.abort();
        }
    }

    pub fn log(&self) -> ServerLog {
        lock(&self.state.log).clone()
    }
}

/// Runs the SSH session for one connection on its own task.
fn run_session<S>(state: &Arc<State>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let config = Arc::new(config(lock(&state.host_key).clone()));
    let handler = Handler {
        state: state.clone(),
        kbd_round: 0,
        lines: HashMap::new(),
    };
    tokio::spawn(async move {
        if let Ok(running) = server::run_stream(config, stream, handler).await {
            let _ = running.await;
        }
    });
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn config(host_key: PrivateKey) -> server::Config {
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::PublicKey);
    methods.push(MethodKind::Password);
    methods.push(MethodKind::KeyboardInteractive);
    server::Config {
        keys: vec![host_key],
        methods,
        // Tests retry sign-in; the default 1 s rejection delay slows them down.
        auth_rejection_time: Duration::from_millis(10),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: None,
        ..Default::default()
    }
}

struct Handler {
    state: Arc<State>,
    kbd_round: u8,
    /// Partial input line per channel, for `exit`.
    lines: HashMap<ChannelId, Vec<u8>>,
}

impl Handler {
    fn user(&self, name: &str) -> Option<&TestUser> {
        self.state.users.iter().find(|u| u.name == name)
    }
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let ok = self.user(user).is_some_and(|u| {
            !u.kbd_only && u.otp.is_none() && u.password.as_deref() == Some(password)
        });
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        let ok = self
            .user(user)
            .and_then(|u| u.key.as_ref())
            .is_some_and(|k| k.key_data() == key.key_data());
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some(u) = self.user(user).cloned() else {
            return Ok(Auth::reject());
        };
        let Some(password) = u.password else {
            return Ok(Auth::reject());
        };
        if self.kbd_round == 0 {
            self.kbd_round = 1;
            let mut prompts = vec![(Cow::Borrowed("Password: "), false)];
            if u.otp.is_some() {
                prompts.push((Cow::Borrowed("Code: "), true));
            }
            return Ok(Auth::Partial {
                name: Cow::Borrowed("Test sign-in"),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(prompts),
            });
        }
        self.kbd_round = 0;
        let answers: Vec<Vec<u8>> = response
            .map(|r| r.map(|b| b.to_vec()).collect())
            .unwrap_or_default();
        let mut expected = vec![password.into_bytes()];
        if let Some(code) = u.otp {
            expected.push(code.into_bytes());
        }
        Ok(if answers == expected {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        {
            let mut log = lock(&self.state.log);
            log.terms.push(term.to_owned());
            log.sizes.push((cols, rows));
        }
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.state.reply_to_shell.load(Ordering::SeqCst) {
            return Ok(());
        }
        session.channel_success(channel)?;
        let greeting = lock(&self.state.greeting).clone();
        session.data(channel, greeting)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        cols: u32,
        rows: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        lock(&self.state.log).sizes.push((cols, rows));
        Ok(())
    }

    /// Echoes input. A line `exit` or `exit N` ends the shell with that status.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        lock(&self.state.log).received.extend_from_slice(data);
        session.data(channel, data.to_vec())?;
        let line = self.lines.entry(channel).or_default();
        for &b in data {
            if b != b'\r' && b != b'\n' {
                line.push(b);
                continue;
            }
            let text = String::from_utf8_lossy(line).trim().to_owned();
            line.clear();
            let status = match text.strip_prefix("exit") {
                Some("") => Some(0),
                Some(rest) if rest.starts_with(char::is_whitespace) => {
                    rest.trim().parse::<u32>().ok()
                }
                _ => None,
            };
            if let Some(status) = status {
                session.exit_status_request(channel, status)?;
                session.eof(channel)?;
                session.close(channel)?;
                break;
            }
        }
        Ok(())
    }
}

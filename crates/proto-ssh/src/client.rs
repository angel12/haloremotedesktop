use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use russh::client;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout_at, Instant};

use crate::keys::{fingerprint, key_type};
use crate::read_ahead::ReadAhead;
use crate::shell::{ShellReader, ShellWriter};
use crate::SshError;

/// The server's host key, as the user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyInfo {
    pub key_type: String,
    pub fingerprint: String,
}

impl HostKeyInfo {
    pub fn of(key: &PublicKey) -> Self {
        Self {
            key_type: key_type(key),
            fingerprint: fingerprint(key),
        }
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Decides whether to trust the server's host key. It may take as long as it
/// likes (it can wait for the user); the connect timeout is paused meanwhile.
pub trait HostKeyCheck: Send + Sync + 'static {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool>;
}

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Keepalive interval; three missed replies end the connection.
    pub keepalive: Option<Duration>,
    /// Bounds connection setup and each authentication/shell network step.
    /// Waiting for host-key or credential prompts does not consume this budget.
    pub timeout: Duration,
}

impl ConnectParams {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            keepalive: Some(Duration::from_secs(30)),
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }
}

pub(crate) struct ClientHandler {
    check: Arc<dyn HostKeyCheck>,
    reached_check: watch::Sender<Option<Instant>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let _ = self.reached_check.send(None);
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        let accepted = self.check.check(HostKeyInfo::of(&key)).await;
        let _ = self.reached_check.send(Some(Instant::now()));
        Ok(accepted)
    }
}

/// An SSH connection that has passed the host-key check, ready to sign in.
pub struct Connection {
    handle: client::Handle<ClientHandler>,
    timeout: Duration,
    transport: Option<Transport>,
}

/// Owns the socket pump even when russh has detached its session task.
pub(crate) struct Transport(tokio::task::JoinHandle<()>);
impl Drop for Transport {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One keyboard-interactive question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbdPrompt {
    pub text: String,
    pub echo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KbdStep {
    Success,
    Failure,
    Questions {
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    },
}

impl From<client::KeyboardInteractiveAuthResponse> for KbdStep {
    fn from(r: client::KeyboardInteractiveAuthResponse) -> Self {
        match r {
            client::KeyboardInteractiveAuthResponse::Success => KbdStep::Success,
            client::KeyboardInteractiveAuthResponse::Failure { .. } => KbdStep::Failure,
            client::KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => KbdStep::Questions {
                name,
                instructions,
                prompts: prompts
                    .into_iter()
                    .map(|p| KbdPrompt {
                        text: p.prompt,
                        echo: p.echo,
                    })
                    .collect(),
            },
        }
    }
}

/// Opens TCP and runs the SSH handshake, asking `check` about the host key.
pub async fn connect(
    params: &ConnectParams,
    check: Arc<dyn HostKeyCheck>,
) -> Result<Connection, SshError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(SshError::Timeout),
        Ok(Err(_)) => return Err(SshError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(SshError::Dns);
    }
    let mut last = SshError::Unreachable;
    let mut stream = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(SshError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                stream = Some(s);
                break;
            }
        }
    }
    let stream = stream.ok_or(last)?;
    let _ = stream.set_nodelay(true);
    handshake(stream, params, check, deadline).await
}

/// Runs the SSH handshake over an open stream, until `deadline` unless the
/// host-key check is pending; re-arm the budget after the decision.
async fn handshake<S>(
    stream: S,
    params: &ConnectParams,
    check: Arc<dyn HostKeyCheck>,
    deadline: Instant,
) -> Result<Connection, SshError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (stream_end, mut session_end) = tokio::io::duplex(64 * 1024);
    let mut stream = stream;
    let transport = Transport(tokio::spawn(async move {
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut session_end).await;
    }));
    let config = Arc::new(client::Config {
        keepalive_interval: params.keepalive,
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    });
    let (reached_tx, mut reached_rx) = watch::channel(Some(deadline));
    let handler = ClientHandler {
        check,
        reached_check: reached_tx,
    };
    // The session must keep reading while it writes, or a server that does the
    // same can deadlock it (see `read_ahead`).
    let handshake = client::connect_stream(config, ReadAhead::new(stream_end), handler);
    tokio::pin!(handshake);
    let timer = sleep_until(deadline);
    tokio::pin!(timer);
    let mut checking = true;
    loop {
        tokio::select! {
            biased;
            r = &mut handshake => return r.map(|handle| Connection { handle, timeout: params.timeout, transport: Some(transport) }).map_err(SshError::from),
            // Once the host-key check starts, the user may take their time.
            changed = reached_rx.changed(), if checking => {
                if changed.is_err() {
                    // Handler teardown can beat the join result. Keep polling
                    // the handshake for its concrete failure, not generic Lost.
                    checking = false;
                    continue;
                }
                if let Some(resumed) = *reached_rx.borrow_and_update() {
                    timer.as_mut().reset(resumed + params.timeout);
                }
            }
            _ = &mut timer, if reached_rx.borrow().is_some() => return Err(SshError::Timeout),
        }
    }
}

impl Connection {
    pub async fn auth_password(&mut self, user: &str, password: &str) -> Result<bool, SshError> {
        let transport = self.transport.take().ok_or(SshError::Lost)?;
        let result = tokio::time::timeout(self.timeout, async {
            Ok(self
                .handle
                .authenticate_password(user, password)
                .await?
                .success())
        })
        .await
        .map_err(|_| SshError::Timeout)?;
        if result.is_ok() {
            self.transport = Some(transport);
        }
        result
    }

    pub async fn auth_key(&mut self, user: &str, key: PrivateKey) -> Result<bool, SshError> {
        let transport = self.transport.take().ok_or(SshError::Lost)?;
        let result = tokio::time::timeout(self.timeout, async {
            // No server-sig-algs extension: assume a modern server (rsa-sha2-256).
            let hash = self
                .handle
                .best_supported_rsa_hash()
                .await?
                .unwrap_or(Some(HashAlg::Sha256));
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            Ok(self
                .handle
                .authenticate_publickey(user, key)
                .await?
                .success())
        })
        .await
        .map_err(|_| SshError::Timeout)?;
        if result.is_ok() {
            self.transport = Some(transport);
        }
        result
    }

    pub async fn kbd_start(&mut self, user: &str) -> Result<KbdStep, SshError> {
        let transport = self.transport.take().ok_or(SshError::Lost)?;
        let result = tokio::time::timeout(self.timeout, async {
            Ok(self
                .handle
                .authenticate_keyboard_interactive_start(user, None)
                .await?
                .into())
        })
        .await
        .map_err(|_| SshError::Timeout)?;
        if result.is_ok() {
            self.transport = Some(transport);
        }
        result
    }

    pub async fn kbd_respond(&mut self, answers: Vec<String>) -> Result<KbdStep, SshError> {
        let transport = self.transport.take().ok_or(SshError::Lost)?;
        let result = tokio::time::timeout(self.timeout, async {
            Ok(self
                .handle
                .authenticate_keyboard_interactive_respond(answers)
                .await?
                .into())
        })
        .await
        .map_err(|_| SshError::Timeout)?;
        if result.is_ok() {
            self.transport = Some(transport);
        }
        result
    }

    /// Requests a PTY and a shell. Call only after signing in.
    pub async fn open_shell(
        mut self,
        term: &str,
        cols: u32,
        rows: u32,
    ) -> Result<(ShellReader, ShellWriter), SshError> {
        let transport = self.transport.take().ok_or(SshError::Lost)?;
        tokio::time::timeout(self.timeout, async move {
            let mut channel = self.handle.channel_open_session().await?;
            let mut pending = VecDeque::new();
            channel
                .request_pty(true, term, cols, rows, 0, 0, &[])
                .await?;
            shell_reply(&mut channel, &mut pending).await?;
            channel.request_shell(true).await?;
            shell_reply(&mut channel, &mut pending).await?;
            let (read, write) = channel.split();
            Ok((
                ShellReader::new(read, pending),
                ShellWriter::new(write, self.handle, transport),
            ))
        })
        .await
        .map_err(|_| SshError::Timeout)?
    }
}

// Preserve early output, but bound what a peer can send before acknowledging setup.
async fn shell_reply(
    channel: &mut russh::Channel<client::Msg>,
    pending: &mut VecDeque<russh::ChannelMsg>,
) -> Result<(), SshError> {
    let mut bytes = 0;
    loop {
        match channel.wait().await {
            Some(russh::ChannelMsg::Success) => return Ok(()),
            Some(russh::ChannelMsg::Failure) => {
                return Err(SshError::Protocol("shell request rejected".into()))
            }
            None | Some(russh::ChannelMsg::Close) => return Err(SshError::Lost),
            Some(message) => {
                if let russh::ChannelMsg::Data { data }
                | russh::ChannelMsg::ExtendedData { data, .. } = &message
                {
                    bytes += data.len();
                }
                if bytes > 1024 * 1024 || pending.len() >= 1024 {
                    return Err(SshError::Protocol(
                        "too much output before shell acknowledgement".into(),
                    ));
                }
                pending.push_back(message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use halo_ssh_testserver::{TestServer, TestUser};

    use super::*;
    use crate::ShellEvent;

    struct TrustAll;

    impl HostKeyCheck for TrustAll {
        fn check(&self, _key: HostKeyInfo) -> BoxFuture<'_, bool> {
            Box::pin(async { true })
        }
    }

    struct Reject;
    impl HostKeyCheck for Reject {
        fn check(&self, _: HostKeyInfo) -> BoxFuture<'_, bool> {
            Box::pin(async { false })
        }
    }

    #[tokio::test]
    async fn handshake_preserves_rejection_when_handler_channel_closes() {
        let server = TestServer::start(vec![]).await;
        for _ in 0..20 {
            let (client, peer) = tokio::io::duplex(65536);
            server.serve(peer);
            let params = ConnectParams::new("localhost", 22);
            let result = handshake(
                client,
                &params,
                Arc::new(Reject),
                Instant::now() + params.timeout,
            )
            .await;
            assert!(matches!(result, Err(SshError::HostKeyRejected)));
        }
    }

    struct SlowTrust;
    impl HostKeyCheck for SlowTrust {
        fn check(&self, _: HostKeyInfo) -> BoxFuture<'_, bool> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(450)).await;
                true
            })
        }
    }

    #[tokio::test]
    async fn prompt_waits_do_not_spend_the_network_budget() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        let (client, peer) = tokio::io::duplex(65536);
        server.serve(peer);
        let mut params = ConnectParams::new("localhost", 22);
        params.timeout = Duration::from_millis(200);
        let mut conn = handshake(
            client,
            &params,
            Arc::new(SlowTrust),
            Instant::now() + params.timeout,
        )
        .await
        .unwrap();
        // Represents time spent in the credential UI, outside network methods.
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(conn.auth_password("alice", "pw").await.unwrap());
        conn.open_shell("xterm", 80, 24).await.unwrap();
    }

    #[tokio::test]
    async fn silent_peer_times_out_authentication_and_shell() {
        for step in 0..5 {
            let user = if step == 4 {
                TestUser::kbd_only("alice", "pw")
            } else {
                TestUser::password("alice", "pw")
            };
            let server = TestServer::start(vec![user]).await;
            let (client, mut proxy_client) = tokio::io::duplex(65536);
            let (mut proxy_server, peer) = tokio::io::duplex(65536);
            server.serve(peer);
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let (ready, paused) = tokio::sync::oneshot::channel();
            let (closed, closure) = tokio::sync::oneshot::channel();
            let proxy = tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut proxy_client, &mut proxy_server) => {},
                    _ = stopped => {
                        let _ = ready.send(());
                        let mut discarded = Vec::new();
                        use tokio::io::AsyncReadExt;
                        let _ = proxy_client.read_to_end(&mut discarded).await;
                        let _ = closed.send(());
                    }
                }
            });
            let mut params = ConnectParams::new("localhost", 22);
            params.timeout = Duration::from_millis(200);
            let mut conn = handshake(
                client,
                &params,
                Arc::new(TrustAll),
                Instant::now() + params.timeout,
            )
            .await
            .unwrap();
            if step == 3 {
                assert!(conn.auth_password("alice", "pw").await.unwrap());
            }
            if step == 4 {
                assert!(matches!(
                    conn.kbd_start("alice").await.unwrap(),
                    KbdStep::Questions { .. }
                ));
            }
            stop.send(()).unwrap();
            paused.await.unwrap();
            let error = tokio::time::timeout(Duration::from_secs(2), async {
                if step == 3 {
                    return conn.open_shell("xterm", 80, 24).await.err();
                }
                let error = match step {
                    0 => conn.auth_password("alice", "pw").await.err(),
                    1 => conn
                        .auth_key("alice", halo_ssh_testserver::random_key())
                        .await
                        .err(),
                    2 => conn.kbd_start("alice").await.err(),
                    4 => conn.kbd_respond(vec!["pw".into()]).await.err(),
                    _ => unreachable!(),
                };
                assert_eq!(
                    conn.auth_password("alice", "pw").await,
                    Err(SshError::Lost),
                    "timed-out transport must never be reused"
                );
                error
            })
            .await
            .expect("network operation hung");
            tokio::time::timeout(Duration::from_secs(2), closure)
                .await
                .expect("timed-out transport leaked its socket")
                .unwrap();
            proxy.await.unwrap();
            let (client, peer) = tokio::io::duplex(65536);
            server.serve(peer);
            let mut fresh = handshake(
                client,
                &params,
                Arc::new(TrustAll),
                Instant::now() + params.timeout,
            )
            .await
            .unwrap();
            if step == 4 {
                assert!(matches!(
                    fresh.kbd_start("alice").await.unwrap(),
                    KbdStep::Questions { .. }
                ));
                assert_eq!(
                    fresh.kbd_respond(vec!["pw".into()]).await.unwrap(),
                    KbdStep::Success
                );
            } else {
                assert!(fresh.auth_password("alice", "pw").await.unwrap());
            }
            assert_eq!(error, Some(SshError::Timeout), "step {step}");
        }
    }

    #[tokio::test]
    async fn shell_acknowledgement_is_required_and_bounded() {
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        server.stall_shell();
        let mut params = ConnectParams::new("127.0.0.1", server.port());
        params.timeout = Duration::from_millis(200);
        let mut conn = connect(&params, Arc::new(TrustAll)).await.unwrap();
        assert!(conn.auth_password("alice", "pw").await.unwrap());
        let result = conn.open_shell("xterm", 80, 24).await;
        assert_eq!(result.err(), Some(SshError::Timeout));
    }

    /// Stock russh, on either end, reads nothing while one of its writes is
    /// blocked. Against such a server, with less buffering between the two
    /// than the SSH windows allow in flight, a client that stops reading while
    /// it writes deadlocks as soon as both directions fill.
    #[tokio::test]
    async fn a_server_that_stops_reading_while_it_writes_cannot_stall_a_paste() {
        const PASTE: usize = 1 << 20;
        const WELCOME: usize = b"welcome\r\n".len();
        let server = TestServer::start(vec![TestUser::password("alice", "pw")]).await;
        // Far less buffering than one window: both directions fill at once.
        let (client_end, server_end) = tokio::io::duplex(16 * 1024);
        server.serve(server_end);
        let params = ConnectParams::new("127.0.0.1", 22);
        let deadline = Instant::now() + params.timeout;
        let mut conn = handshake(client_end, &params, Arc::new(TrustAll), deadline)
            .await
            .expect("handshake");
        assert!(conn.auth_password("alice", "pw").await.expect("sign in"));
        let (mut reader, writer) = conn.open_shell("xterm", 80, 24).await.expect("shell");
        // Keeps the writer, which owns the connection, until the test ends.
        let paste = tokio::spawn(async move {
            writer.write(&vec![b'a'; PASTE]).await.expect("write");
            writer
        });
        let mut got = 0;
        let echoed = tokio::time::timeout(Duration::from_secs(10), async {
            while got < WELCOME + PASTE {
                match reader.next().await {
                    ShellEvent::Data(bytes) => got += bytes.len(),
                    other => panic!("unexpected {other:?}"),
                }
            }
        })
        .await;
        assert!(
            echoed.is_ok(),
            "stalled after {got} of {} bytes",
            WELCOME + PASTE
        );
        assert_eq!(got, WELCOME + PASTE);
        let _writer = paste.await.expect("paste task");
    }
}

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
    /// Covers name lookup, TCP connect, and the handshake up to the host-key check.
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
    reached_check: watch::Sender<bool>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let _ = self.reached_check.send(true);
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        Ok(self.check.check(HostKeyInfo::of(&key)).await)
    }
}

/// An SSH connection that has passed the host-key check, ready to sign in.
pub struct Connection {
    handle: client::Handle<ClientHandler>,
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
/// host-key check has started.
async fn handshake<S>(
    stream: S,
    params: &ConnectParams,
    check: Arc<dyn HostKeyCheck>,
    deadline: Instant,
) -> Result<Connection, SshError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let config = Arc::new(client::Config {
        keepalive_interval: params.keepalive,
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    });
    let (reached_tx, mut reached_rx) = watch::channel(false);
    let handler = ClientHandler {
        check,
        reached_check: reached_tx,
    };
    // The session must keep reading while it writes, or a server that does the
    // same can deadlock it (see `read_ahead`).
    let handshake = client::connect_stream(config, ReadAhead::new(stream), handler);
    tokio::pin!(handshake);
    let timer = sleep_until(deadline);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            biased;
            r = &mut handshake => return r.map(|handle| Connection { handle }).map_err(SshError::from),
            // Once the host-key check starts, the user may take their time.
            _ = &mut timer, if !*reached_rx.borrow() => return Err(SshError::Timeout),
            _ = reached_rx.changed(), if !*reached_rx.borrow() => {}
        }
    }
}

impl Connection {
    pub async fn auth_password(&mut self, user: &str, password: &str) -> Result<bool, SshError> {
        Ok(self
            .handle
            .authenticate_password(user, password)
            .await?
            .success())
    }

    pub async fn auth_key(&mut self, user: &str, key: PrivateKey) -> Result<bool, SshError> {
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
    }

    pub async fn kbd_start(&mut self, user: &str) -> Result<KbdStep, SshError> {
        Ok(self
            .handle
            .authenticate_keyboard_interactive_start(user, None)
            .await?
            .into())
    }

    pub async fn kbd_respond(&mut self, answers: Vec<String>) -> Result<KbdStep, SshError> {
        Ok(self
            .handle
            .authenticate_keyboard_interactive_respond(answers)
            .await?
            .into())
    }

    /// Requests a PTY and a shell. Call only after signing in.
    pub async fn open_shell(
        self,
        term: &str,
        cols: u32,
        rows: u32,
    ) -> Result<(ShellReader, ShellWriter), SshError> {
        let channel = self.handle.channel_open_session().await?;
        channel
            .request_pty(true, term, cols, rows, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        let (read, write) = channel.split();
        Ok((ShellReader::new(read), ShellWriter::new(write, self.handle)))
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

//! TCP and TLS connections to a Halo server. TLS is rustls with ring, judged
//! by the system's trust store (rustls-platform-verifier), so a server with a
//! Let's Encrypt or a privately trusted certificate works and anything else
//! is refused: unlike the remote-desktop clients there is no "trust anyway".

use std::sync::Arc;
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::TlsConnector;

use crate::{ClientError, ServerUrl};

/// A connected byte stream, plain or TLS.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub type BoxIo = Box<dyn Io>;

fn tls_config(alpn: &[&[u8]]) -> Result<ClientConfig, ClientError> {
    let provider = Arc::new(ring::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
        .map_err(|e| ClientError::Certificate(e.to_string()))?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| ClientError::Certificate(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
    Ok(config)
}

/// Opens a connection to the server within `timeout`, with TLS for `https`.
/// `alpn` is offered on TLS (`http/1.1` for both requests and the stream).
pub(crate) async fn connect(url: &ServerUrl, timeout: Duration) -> Result<BoxIo, ClientError> {
    tokio::time::timeout(timeout, connect_inner(url))
        .await
        .map_err(|_| ClientError::Unreachable("timed out".into()))?
}

async fn connect_inner(url: &ServerUrl) -> Result<BoxIo, ClientError> {
    let tcp = TcpStream::connect((url.host(), url.port()))
        .await
        .map_err(|e| ClientError::Unreachable(format!("{:?}", e.kind())))?;
    let _ = tcp.set_nodelay(true);
    // A peer that vanished shows up within about a minute even when idle.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
    if !url.is_tls() {
        return Ok(Box::new(tcp));
    }
    let name = ServerName::try_from(url.host().to_owned())
        .map_err(|_| ClientError::Unreachable("invalid host name".into()))?;
    let tls = TlsConnector::from(Arc::new(tls_config(&[b"http/1.1"])?))
        .connect(name, tcp)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidData => ClientError::Certificate(e.to_string()),
            kind => ClientError::Unreachable(format!("{kind:?}")),
        })?;
    Ok(Box::new(tls))
}

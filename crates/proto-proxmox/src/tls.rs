//! The TLS connection to a Proxmox node: our own handshake (`halo-tls`), so the
//! certificate is known before anything is sent.

use std::net::SocketAddr;
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};

use halo_tls::{system_trust_for_host, within, CertInfo, Presented, SYSTEM_TRUST_LIMIT};

use crate::ProxmoxError;

pub use halo_tls::TlsStream;

impl From<halo_tls::Error> for ProxmoxError {
    fn from(e: halo_tls::Error) -> Self {
        match e {
            halo_tls::Error::Protocol(text) => ProxmoxError::Protocol(text),
            halo_tls::Error::Io(kind) => std::io::Error::from(kind).into(),
        }
    }
}

/// Connects to `host:port` and runs the TLS handshake, offering `http/1.1`.
/// Nothing is sent. With `expect` (a fingerprint accepted earlier, in
/// [`CertInfo::sha256`]'s form) a different certificate fails with
/// `CertChanged`. `trusted_by_system` in the result is false; ask
/// [`check_system_trust`] if it matters.
pub async fn open(
    host: &str,
    port: u16,
    timeout: Duration,
    expect: Option<&str>,
) -> Result<(TlsStream, CertInfo), ProxmoxError> {
    let (tls, info, _) = open_presented(host, port, timeout, expect).await?;
    Ok((tls, info))
}

/// [`open`], also returning what the server sent, for [`check_system_trust`].
pub async fn open_presented(
    host: &str,
    port: u16,
    timeout: Duration,
    expect: Option<&str>,
) -> Result<(TlsStream, CertInfo, Presented), ProxmoxError> {
    let deadline = Instant::now() + timeout;
    let addrs: Vec<SocketAddr> =
        match timeout_at(deadline, tokio::net::lookup_host((host, port))).await {
            Err(_) => return Err(ProxmoxError::Timeout),
            Ok(Err(_)) => return Err(ProxmoxError::Dns),
            Ok(Ok(addrs)) => addrs.collect(),
        };
    if addrs.is_empty() {
        return Err(ProxmoxError::Dns);
    }
    let mut last = ProxmoxError::Unreachable;
    let mut tcp = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(ProxmoxError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                tcp = Some(s);
                break;
            }
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_nodelay(true);
    // A dead peer shows up within about a minute even while nothing is sent.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);

    let (tls, presented) = timeout_at(deadline, halo_tls::connect(tcp, host, &[b"http/1.1"]))
        .await
        .map_err(|_| ProxmoxError::Timeout)??;
    let info = CertInfo::parse(presented.leaf.as_ref(), host)?;
    if expect.is_some_and(|accepted| accepted != info.sha256) {
        return Err(ProxmoxError::CertChanged);
    }
    Ok((tls, info, presented))
}

/// Whether this device authorizes the server for `host`: SAN identity and
/// successful platform verification. The OS gets `SYSTEM_TRUST_LIMIT`; no answer
/// is false. A CA-authorized renewal may supersede a previous manual pin.
pub fn check_system_trust(
    presented: &Presented,
    host: &str,
) -> impl std::future::Future<Output = bool> + Send + 'static {
    let leaf = presented.leaf.clone();
    let chain = presented.chain.clone();
    let host = host.to_owned();
    within(SYSTEM_TRUST_LIMIT, move || {
        system_trust_for_host(&leaf, &chain, &host, Vec::new())
    })
}

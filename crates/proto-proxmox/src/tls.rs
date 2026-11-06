//! The TLS connection to a Proxmox node: our own handshake (`halo-tls`), so the
//! certificate is known before anything is sent.

use std::time::Duration;

use halo_tls::{system_trust_for_host, within, CertInfo, Presented, SYSTEM_TRUST_LIMIT};

use crate::ProxmoxError;

pub use halo_tls::TlsStream;

impl From<halo_tls::OpenError> for ProxmoxError {
    fn from(e: halo_tls::OpenError) -> Self {
        match e {
            halo_tls::OpenError::Dns => ProxmoxError::Dns,
            halo_tls::OpenError::Timeout => ProxmoxError::Timeout,
            halo_tls::OpenError::Unreachable => ProxmoxError::Unreachable,
            halo_tls::OpenError::CertChanged => ProxmoxError::CertChanged,
            halo_tls::OpenError::Io(kind) => std::io::Error::from(kind).into(),
            halo_tls::OpenError::Tls(e) => e.into(),
        }
    }
}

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
    Ok(halo_tls::open_presented(host, port, timeout, expect, &[b"http/1.1"]).await?)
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

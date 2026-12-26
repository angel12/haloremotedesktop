//! TLS for Halo's clients (RDP, Proxmox). Unlike `ironrdp-tls`, the handshake
//! signature is still checked against the certificate's key; only the chain is
//! left to the user's trust decision, which runs after the handshake and before
//! anything is sent. Asking the OS whether it trusts the chain is separate,
//! optional and time-limited (see [`within`]): only the certificate prompt
//! wants it.
#![forbid(unsafe_code)]

pub mod cert;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};
use tokio_rustls::TlsConnector;

pub use crate::cert::{fingerprint, server_name, system_trust, system_trust_for_host, CertInfo};

/// Why a TLS connection failed. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The handshake or the certificate was unacceptable; the text says why.
    #[error("{0}")]
    Protocol(String),
    /// The transport failed; callers classify the kind as they do for any I/O error.
    #[error("I/O error: {0:?}")]
    Io(std::io::ErrorKind),
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.kind())
    }
}

pub type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;

/// How long the OS gets to judge a certificate chain before the prompt goes
/// ahead without an answer.
pub const SYSTEM_TRUST_LIMIT: Duration = Duration::from_secs(3);

/// The certificates the server sent, kept for a later system-trust check.
pub struct Presented {
    pub leaf: CertificateDer<'static>,
    pub chain: Vec<CertificateDer<'static>>,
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

/// Runs a blocking `check` off the runtime; false if it takes longer than
/// `limit` or fails. (A check that outlives the limit is left to finish on
/// its own blocking thread.)
pub async fn within(limit: Duration, check: impl FnOnce() -> bool + Send + 'static) -> bool {
    tokio::time::timeout(limit, tokio::task::spawn_blocking(check))
        .await
        .map(|joined| joined.unwrap_or(false))
        .unwrap_or(false)
}

/// Accepts any chain, keeping what the server sent for the trust decision.
#[derive(Debug)]
struct Recorder {
    provider: Arc<CryptoProvider>,
    seen: Mutex<Option<(CertificateDer<'static>, Vec<CertificateDer<'static>>)>>,
}

impl ServerCertVerifier for Recorder {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let chain = intermediates
            .iter()
            .map(|c| c.clone().into_owned())
            .collect();
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((end_entity.clone().into_owned(), chain));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Runs the TLS handshake over `tcp`, offering `alpn`, and returns the
/// stream with the certificates the server sent: the signature is checked,
/// the chain is recorded and not judged. Describe the leaf with
/// [`CertInfo::parse`]; the OS is only asked on demand, from [`Presented`].
pub async fn connect(
    tcp: TcpStream,
    host: &str,
    alpn: &[&[u8]],
) -> Result<(TlsStream, Presented), Error> {
    // Always name the provider: test builds link aws-lc too, through the test servers.
    let provider = Arc::new(ring::default_provider());
    let recorder = Arc::new(Recorder {
        provider: provider.clone(),
        seen: Mutex::new(None),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Protocol(format!("TLS setup: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(recorder.clone())
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    // Session keys never go to a key log, whatever the environment says.
    config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
    let tls = TlsConnector::from(Arc::new(config))
        .connect(server_name(host), tcp)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidData => Error::Protocol(format!("TLS: {e}")),
            kind => Error::Io(kind),
        })?;
    let (leaf, chain) = recorder
        .seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| Error::Protocol("TLS: no server certificate".into()))?;
    Ok((tls, Presented { leaf, chain }))
}

/// Why [`open_presented`] failed. Callers map these onto their own errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("the name did not resolve")]
    Dns,
    #[error("timed out")]
    Timeout,
    #[error("no address could be reached")]
    Unreachable,
    /// The certificate differs from the fingerprint accepted earlier.
    #[error("the certificate changed")]
    CertChanged,
    /// A TCP failure; callers classify the kind as they do for any I/O error.
    #[error("I/O error: {0:?}")]
    Io(std::io::ErrorKind),
    #[error(transparent)]
    Tls(#[from] Error),
}

/// Connects to `host:port` and runs the TLS handshake, offering `alpn`.
/// Nothing is sent. The whole open takes at most `timeout`. With `expect`
/// (a fingerprint accepted earlier, in [`CertInfo::sha256`]'s form) a
/// different certificate fails with `CertChanged`.
pub async fn open_presented(
    host: &str,
    port: u16,
    timeout: Duration,
    expect: Option<&str>,
    alpn: &[&[u8]],
) -> Result<(TlsStream, CertInfo, Presented), OpenError> {
    let deadline = Instant::now() + timeout;
    let addrs: Vec<SocketAddr> =
        match timeout_at(deadline, tokio::net::lookup_host((host, port))).await {
            Err(_) => return Err(OpenError::Timeout),
            Ok(Err(_)) => return Err(OpenError::Dns),
            Ok(Ok(addrs)) => addrs.collect(),
        };
    if addrs.is_empty() {
        return Err(OpenError::Dns);
    }
    let mut last = OpenError::Unreachable;
    let mut tcp = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(OpenError::Timeout),
            Ok(Err(e)) => last = OpenError::Io(e.kind()),
            Ok(Ok(s)) => {
                tcp = Some(s);
                break;
            }
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_nodelay(true);
    // An idle session learns the server is gone only by sending: a reset that
    // never arrives (lost, suppressed by macOS RST rate limiting, or a dead
    // network) leaves the reader waiting. Probing after 5 s idle notices within
    // about 11 s; each probe is one empty segment.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(5))
        .with_interval(Duration::from_secs(2))
        .with_retries(3);
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);

    let (tls, presented) = timeout_at(deadline, connect(tcp, host, alpn))
        .await
        .map_err(|_| OpenError::Timeout)??;
    let info = CertInfo::parse(presented.leaf.as_ref(), host)?;
    if expect.is_some_and(|accepted| accepted != info.sha256) {
        return Err(OpenError::CertChanged);
    }
    Ok((tls, info, presented))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, DnType, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::rustls::pki_types::PrivateKeyDer;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::TlsAcceptor;

    #[tokio::test]
    async fn the_handshake_reports_the_servers_certificate() {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, "PC01");
        let cert = params.self_signed(&key).unwrap();
        let der = cert.der().to_vec();
        let server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let mut b = [0u8; 4];
            tls.read_exact(&mut b).await.unwrap();
            tls.write_all(&b).await.unwrap();
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let (mut tls, presented) = connect(tcp, "pc01", &[]).await.unwrap();
        let info = CertInfo::parse(presented.leaf.as_ref(), "pc01").unwrap();
        assert_eq!(info.sha256, fingerprint(&der));
        assert!(info.name_matches);
        // The handshake itself never asks the OS.
        assert!(!info.trusted_by_system);
        tls.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        tls.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[tokio::test]
    async fn the_offered_protocol_is_negotiated() {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new(vec!["pve.test".to_owned()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let mut server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.der().to_vec())],
                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        server.alpn_protocols = vec![b"http/1.1".to_vec()];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = acceptor.accept(tcp).await.unwrap();
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let (tls, _) = connect(tcp, "pve.test", &[b"http/1.1"]).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
    }

    #[tokio::test]
    async fn open_checks_the_accepted_fingerprint() {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let der = cert.der().to_vec();
        let server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let _ = acceptor.accept(tcp).await;
                });
            }
        });
        let wait = Duration::from_secs(5);
        let host = "127.0.0.1";
        let good = fingerprint(&der);
        assert!(open_presented(host, port, wait, None, &[]).await.is_ok());
        assert!(open_presented(host, port, wait, Some(&good), &[])
            .await
            .is_ok());
        assert!(matches!(
            open_presented(host, port, wait, Some("00:11:22"), &[])
                .await
                .err(),
            Some(OpenError::CertChanged)
        ));
    }

    #[tokio::test]
    async fn a_hang_up_before_tls_is_a_lost_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // Accept, then hang up before TLS.
            let _ = listener.accept().await.unwrap();
        });
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert!(matches!(
            connect(tcp, "pc01", &[]).await.err(),
            Some(Error::Io(_))
        ));
    }

    #[tokio::test]
    async fn a_quick_check_gives_its_answer() {
        assert!(within(Duration::from_secs(5), || true).await);
        assert!(!within(Duration::from_secs(5), || false).await);
    }

    #[tokio::test]
    async fn a_slow_check_is_given_up_on() {
        let started = std::time::Instant::now();
        let answer = within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(500));
            true
        })
        .await;
        assert!(!answer);
        assert!(started.elapsed() < Duration::from_millis(400));
    }

    #[tokio::test]
    async fn a_panicking_check_is_false() {
        assert!(!within(Duration::from_secs(5), || panic!("boom")).await);
    }
}

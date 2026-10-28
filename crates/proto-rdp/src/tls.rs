//! The TLS upgrade. Unlike `ironrdp-tls`, the handshake signature is still
//! checked against the certificate's key; only the chain is left to the
//! user's trust decision, which runs after the handshake and before anything
//! is sent.

use std::sync::{Arc, Mutex};

use tokio::net::TcpStream;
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

use crate::cert::{server_name, system_trust, CertInfo};
use crate::error::RdpError;

pub type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;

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

/// Runs the TLS handshake over `tcp` and describes the server's certificate.
/// `extra_roots` is for tests only (a test CA the system doesn't know).
pub async fn upgrade(
    tcp: TcpStream,
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> Result<(TlsStream, CertInfo), RdpError> {
    // Always name the provider: test builds link aws-lc too, through the test server.
    let provider = Arc::new(ring::default_provider());
    let recorder = Arc::new(Recorder {
        provider: provider.clone(),
        seen: Mutex::new(None),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RdpError::Protocol(format!("TLS setup: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(recorder.clone())
        .with_no_client_auth();
    // RDP's TLS carries CredSSP, which needs no ALPN and must never log keys.
    config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
    let tls = TlsConnector::from(Arc::new(config))
        .connect(server_name(host), tcp)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidData => RdpError::Protocol(format!("TLS: {e}")),
            _ => RdpError::from(e),
        })?;
    let (leaf, chain) = recorder
        .seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| RdpError::Protocol("TLS: no server certificate".into()))?;
    let mut info = CertInfo::parse(leaf.as_ref(), host)?;
    let host = host.to_owned();
    info.trusted_by_system =
        tokio::task::spawn_blocking(move || system_trust(&leaf, &chain, &host, extra_roots))
            .await
            .unwrap_or(false);
    Ok((tls, info))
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

    use crate::cert::fingerprint;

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
        let (mut tls, info) = upgrade(tcp, "pc01", Vec::new()).await.unwrap();
        assert_eq!(info.sha256, fingerprint(&der));
        assert!(info.name_matches);
        assert!(!info.trusted_by_system);
        tls.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        tls.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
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
        assert_eq!(
            upgrade(tcp, "pc01", Vec::new()).await.err(),
            Some(RdpError::Lost)
        );
    }
}

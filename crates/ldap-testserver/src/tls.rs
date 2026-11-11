//! A throwaway certificate authority for TLS tests.

use std::net::IpAddr;
use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, Ia5String, IsCa, KeyPair,
    SanType,
};
use tokio_rustls::rustls::crypto::ring::default_provider;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::ServerConfig;

/// A self-signed test CA ("Halo Test LDAP CA") that signs server leaves.
pub struct TestCa {
    cert: rcgen::Certificate,
    key: KeyPair,
}

impl Default for TestCa {
    fn default() -> Self {
        Self::new()
    }
}

impl TestCa {
    /// A fresh CA with a new key.
    pub fn new() -> TestCa {
        let key = KeyPair::generate().expect("generate CA key");
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "Halo Test LDAP CA");
        params.distinguished_name = dn;
        let cert = params.self_signed(&key).expect("self-sign CA");
        TestCa { cert, key }
    }

    /// The CA certificate, PEM encoded.
    pub fn cert_pem(&self) -> String {
        self.cert.pem()
    }

    /// The CA certificate, DER encoded (for building a client root store).
    pub fn cert_der(&self) -> Vec<u8> {
        self.cert.der().to_vec()
    }

    /// A server config whose leaf certificate is signed by this CA and names
    /// `localhost`, `127.0.0.1` and `host` (a DNS name or an IP address).
    pub fn server_config(&self, host: &str) -> Arc<ServerConfig> {
        let mut sans = vec!["localhost", "127.0.0.1"];
        if !sans.contains(&host) {
            sans.push(host);
        }
        self.server_config_with_sans(&sans)
    }

    /// Like [`TestCa::server_config`] but the leaf names exactly `sans`
    /// (each a DNS name or an IP address): for hostname-mismatch tests.
    pub fn server_config_with_sans(&self, sans: &[&str]) -> Arc<ServerConfig> {
        let key = KeyPair::generate().expect("generate leaf key");
        let mut params = CertificateParams::default();
        params.subject_alt_names = sans
            .iter()
            .map(|s| match s.parse::<IpAddr>() {
                Ok(ip) => SanType::IpAddress(ip),
                Err(_) => SanType::DnsName(Ia5String::try_from(s.to_string()).expect("ascii SAN")),
            })
            .collect();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "Halo Test LDAP server");
        params.distinguished_name = dn;
        let leaf = params
            .signed_by(&key, &self.cert, &self.key)
            .expect("sign leaf");
        let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], der)
            .expect("server certificate");
        Arc::new(config)
    }
}

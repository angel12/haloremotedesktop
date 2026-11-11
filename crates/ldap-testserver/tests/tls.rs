//! LDAPS and StartTLS, driven by a real client (`ldap3`) over a test CA.

use std::sync::Arc;
use std::time::Duration;

use halo_ldap_testserver::rustls::crypto::ring::default_provider;
use halo_ldap_testserver::rustls::pki_types::CertificateDer;
use halo_ldap_testserver::rustls::{ClientConfig, RootCertStore};
use halo_ldap_testserver::{Directory, LdapTestServer, Profile, TestCa, SERVICE_PASSWORD};
use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope};

fn client_config(ca: Option<&TestCa>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    if let Some(ca) = ca {
        roots.add(CertificateDer::from(ca.cert_der())).unwrap();
    }
    let cfg = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(cfg)
}

fn settings(ca: Option<&TestCa>, starttls: bool) -> LdapConnSettings {
    LdapConnSettings::new()
        .set_config(client_config(ca))
        .set_starttls(starttls)
        .set_conn_timeout(Duration::from_secs(10))
}

async fn open(url: &str, s: LdapConnSettings) -> Result<Ldap, ldap3::LdapError> {
    let (conn, ldap) = LdapConnAsync::with_settings(s, url).await?;
    ldap3::drive!(conn);
    Ok(ldap)
}

fn directory() -> Directory {
    Directory::seeded(Profile::ActiveDirectory)
}

async fn bind_and_search(ldap: &mut Ldap, dir: &Directory) {
    let rc = ldap
        .simple_bind(&dir.service_dn(), SERVICE_PASSWORD)
        .await
        .unwrap()
        .rc;
    assert_eq!(rc, 0);
    let ldap3::SearchResult(rs, res) = ldap
        .search(
            &dir.base_dn(),
            Scope::Subtree,
            "(objectClass=*)",
            vec!["1.1"],
        )
        .await
        .unwrap();
    assert_eq!(res.rc, 0);
    assert!(!rs.is_empty());
}

#[tokio::test]
async fn ldaps_with_trusted_ca_works() {
    let ca = TestCa::new();
    let dir = directory();
    let server = LdapTestServer::start_ldaps(dir.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    assert!(server.url().starts_with("ldaps://localhost:"));
    let mut ldap = open(&server.url(), settings(Some(&ca), false))
        .await
        .unwrap();
    bind_and_search(&mut ldap, &dir).await;
}

#[tokio::test]
async fn ldaps_without_the_ca_fails_the_handshake() {
    let ca = TestCa::new();
    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    assert!(open(&server.url(), settings(None, false)).await.is_err());
}

#[tokio::test]
async fn ldaps_with_another_ca_fails_the_handshake() {
    let ca = TestCa::new();
    let other = TestCa::new();
    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    assert!(open(&server.url(), settings(Some(&other), false))
        .await
        .is_err());
}

#[tokio::test]
async fn ldaps_hostname_mismatch_is_refused() {
    let ca = TestCa::new();
    // The CA is trusted, but the leaf does not name `localhost`. (127.0.0.2
    // would not do on macOS: only 127.0.0.1 is bound on the loopback.)
    let cfg = ca.server_config_with_sans(&["ldap.other.example"]);
    let server = LdapTestServer::start_ldaps(directory(), cfg).await.unwrap();
    assert!(open(&server.url(), settings(Some(&ca), false))
        .await
        .is_err());
}

#[tokio::test]
async fn starttls_then_bind_and_search() {
    let ca = TestCa::new();
    let dir = directory();
    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    assert!(server.url().starts_with("ldap://localhost:"));
    assert!(!server.starttls_used());
    let mut ldap = open(&server.url(), settings(Some(&ca), true))
        .await
        .unwrap();
    // The server records the upgrade just after its handshake returns, which
    // can be a moment after the client's does; the bind below is only
    // answered once it has.
    bind_and_search(&mut ldap, &dir).await;
    assert!(server.starttls_used());
}

#[tokio::test]
async fn starttls_without_the_ca_fails() {
    let ca = TestCa::new();
    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    assert!(open(&server.url(), settings(None, true)).await.is_err());
    assert!(!server.starttls_used());
}

#[tokio::test]
async fn bind_and_search_before_starttls_get_confidentiality_required() {
    let ca = TestCa::new();
    let dir = directory();
    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut ldap = open(&server.url(), settings(Some(&ca), false))
        .await
        .unwrap();
    let rc = ldap
        .simple_bind(&dir.service_dn(), SERVICE_PASSWORD)
        .await
        .unwrap()
        .rc;
    assert_eq!(rc, 13);
    let res = ldap
        .search(
            &dir.base_dn(),
            Scope::Subtree,
            "(objectClass=*)",
            vec!["1.1"],
        )
        .await
        .unwrap();
    assert_eq!(res.1.rc, 13);
    assert!(!server.starttls_used());
}

#[tokio::test]
async fn second_starttls_gets_operations_error() {
    let ca = TestCa::new();
    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut ldap = open(&server.url(), settings(Some(&ca), true))
        .await
        .unwrap();
    let res = ldap
        .extended(ldap3::exop::Exop {
            name: Some("1.3.6.1.4.1.1466.20037".to_string()),
            val: None,
        })
        .await
        .map(|r| r.1.rc)
        .unwrap();
    assert_eq!(res, 1);
}

#[tokio::test]
async fn unreachable_applies_to_tls_servers() {
    let ca = TestCa::new();
    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    server.set_unreachable(true);
    assert!(open(&server.url(), settings(Some(&ca), false))
        .await
        .is_err());
    server.set_unreachable(false);
    assert!(open(&server.url(), settings(Some(&ca), false))
        .await
        .is_ok());
}

#[tokio::test]
async fn ca_pem_is_a_certificate() {
    assert!(TestCa::new()
        .cert_pem()
        .starts_with("-----BEGIN CERTIFICATE-----"));
}

#[tokio::test]
async fn whoami_before_starttls_gets_confidentiality_required() {
    let ca = TestCa::new();
    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut ldap = open(&server.url(), settings(Some(&ca), false))
        .await
        .unwrap();
    let rc = ldap
        .extended(ldap3::exop::WhoAmI)
        .await
        .map(|r| r.1.rc)
        .unwrap();
    assert_eq!(rc, 13);
}

fn ber_len(n: usize) -> Vec<u8> {
    if n < 128 {
        vec![n as u8]
    } else {
        vec![0x81, n as u8]
    }
}

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend(ber_len(body.len()));
    v.extend_from_slice(body);
    v
}

fn msg(id: u8, op: Vec<u8>) -> Vec<u8> {
    let mut body = tlv(0x02, &[id]);
    body.extend(op);
    tlv(0x30, &body)
}

fn starttls_request() -> Vec<u8> {
    msg(1, tlv(0x77, &tlv(0x80, b"1.3.6.1.4.1.1466.20037")))
}

fn anonymous_bind() -> Vec<u8> {
    let mut b = tlv(0x02, &[3]);
    b.extend(tlv(0x04, b""));
    b.extend(tlv(0x80, b""));
    msg(2, tlv(0x60, &b))
}

#[tokio::test]
async fn data_buffered_behind_starttls_closes_the_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ca = TestCa::new();
    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
        .await
        .unwrap();
    let port = server.url().rsplit(':').next().unwrap().to_string();
    let mut sock = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .unwrap();
    let mut both = starttls_request();
    both.extend(anonymous_bind());
    sock.write_all(&both).await.unwrap();
    // The StartTLS response may arrive, but the stream then ends: no handshake.
    let mut all = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut all)).await;
    assert!(read.is_ok(), "server did not close the connection");
    assert!(!server.starttls_used());
}

#[tokio::test]
async fn identity_is_anonymous_after_starttls() {
    let ca = TestCa::new();
    let dir = directory();
    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut ldap = open(&server.url(), settings(Some(&ca), true))
        .await
        .unwrap();
    let res = ldap
        .search(
            &dir.base_dn(),
            Scope::Subtree,
            "(objectClass=*)",
            vec!["1.1"],
        )
        .await
        .unwrap();
    assert_ne!(res.1.rc, 0);
    assert_ne!(res.1.rc, 13);
}

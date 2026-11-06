use halo_proto_rdp::{connect, ConnectParams, RdpCredential, RdpError};
use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use halo_tls::fingerprint;
use zeroize::Zeroizing;

fn credential(password: &str) -> RdpCredential {
    RdpCredential::new(USER, "", Zeroizing::new(password.to_owned()))
}

fn params(server: &TestRdpServer) -> ConnectParams {
    ConnectParams::new("127.0.0.1", server.port())
}

#[tokio::test]
async fn nla_sign_in_reaches_the_desktop() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(hs.certificate().sha256, fingerprint(&server.certificate()));
    assert!(
        hs.certificate().name_matches,
        "the test certificate names 127.0.0.1"
    );
    assert!(hs.uses_nla());
    let connected = hs.sign_in(Some(&credential(PASSWORD))).await.unwrap();
    assert_eq!(connected.desktop_size(), (1024, 768));
}

#[tokio::test]
async fn a_self_signed_certificate_is_not_trusted_by_the_system() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    assert!(!hs.certificate().trusted_by_system);
    assert!(!hs.system_trust().await);
}

#[tokio::test]
async fn a_wrong_password_is_an_auth_failure() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    let err = hs.sign_in(Some(&credential("wrong"))).await.err().unwrap();
    assert_eq!(
        err,
        RdpError::AuthFailed(Some("The user name or password is incorrect.".into()))
    );
}

#[tokio::test]
async fn tls_only_signs_in_without_nla() {
    let server = TestRdpServer::start(TestRdpConfig {
        security: Security::Tls,
        ..TestRdpConfig::default()
    })
    .await;
    let mut p = params(&server);
    p.nla = false;
    let hs = connect(&p).await.unwrap();
    assert!(!hs.uses_nla());
    hs.sign_in(Some(&credential(PASSWORD))).await.unwrap();
}

#[tokio::test]
async fn a_rotated_certificate_has_a_new_fingerprint() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let first = connect(&params(&server))
        .await
        .unwrap()
        .certificate()
        .sha256
        .clone();
    server.rotate_certificate();
    let second = connect(&params(&server))
        .await
        .unwrap()
        .certificate()
        .sha256
        .clone();
    assert_ne!(first, second);
}

#[tokio::test]
async fn nothing_listening_is_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let err = connect(&ConnectParams::new("127.0.0.1", port)).await.err();
    assert_eq!(err, Some(RdpError::Refused));
}

#[tokio::test]
async fn requested_nla_rejects_tls_only_before_sign_in() {
    let server = TestRdpServer::start(TestRdpConfig {
        security: Security::Tls,
        ..TestRdpConfig::default()
    })
    .await;
    let hs = connect(&params(&server)).await.unwrap();
    assert!(!hs.uses_nla());
    assert!(matches!(
        hs.sign_in(Some(&credential(PASSWORD))).await,
        Err(RdpError::Unsupported(_))
    ));
}

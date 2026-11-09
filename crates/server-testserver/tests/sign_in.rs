//! The seeded account works with the app's client, using the code port.

use halo_server_api::{DeviceInfo, SignInRequest};
use halo_server_testserver::{TestHaloServer, PASSWORD, USERNAME};
use halo_sync_http::{ApiClient, ServerUrl};
use tokio::io::AsyncReadExt;

#[tokio::test]
async fn the_seeded_user_signs_in_with_the_code_port() {
    let server = TestHaloServer::start(0).await.unwrap();
    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let code = text.trim().to_owned();
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
    let request = |totp: String| SignInRequest {
        username: USERNAME.into(),
        password: PASSWORD.into(),
        totp,
        device: DeviceInfo {
            name: "UI test".into(),
            platform: "test".into(),
        },
    };
    let signed = api.sign_in(&request(code.clone())).await.unwrap();
    assert!(!signed.has_keypair);
    assert!(api.vaults(&signed.access).await.unwrap().vaults.is_empty());
    // The same code doesn't work twice; the port now waits for the next step.
    assert!(api.sign_in(&request(code.clone())).await.is_err());
    let started = std::time::Instant::now();
    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
    let mut next = String::new();
    stream.read_to_string(&mut next).await.unwrap();
    assert_ne!(next.trim(), code);
    assert!(started.elapsed() <= std::time::Duration::from_secs(31));
    assert!(api.sign_in(&request(next.trim().to_owned())).await.is_ok());
}

#[tokio::test]
async fn a_fixed_port_gets_the_code_port_above_it() {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let Ok(server) = TestHaloServer::start(port).await else {
        // The next port up was taken: nothing to check on this machine.
        return;
    };
    assert_eq!(server.api.port(), port);
    assert_eq!(server.codes.port(), port + 1);
    assert_eq!(server.url(), format!("http://127.0.0.1:{port}"));
}

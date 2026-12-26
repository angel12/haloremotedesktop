//! The API client and session against an in-process server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    ChangePasswordRequest, DeviceInfo, ErrorCode, SignInRequest, SignInResponse,
};
use halo_sync_http::{ApiClient, ClientError, RefreshTiming, ServerUrl, Session, TokenSink};

#[derive(Default)]
struct Sink {
    saved: Mutex<Vec<String>>,
    fail: Mutex<bool>,
}

impl TokenSink for Sink {
    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        if *self.fail.lock().unwrap() {
            return Err("disk full".into());
        }
        self.saved.lock().unwrap().push(token.to_owned());
        Ok(())
    }
}

fn client(server: &TestServer) -> ApiClient {
    ApiClient::new(ServerUrl::parse(&server.url()).unwrap())
}

async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
    client(server)
        .sign_in(&SignInRequest {
            username: user.username.clone(),
            password: user.password.clone(),
            totp: server.totp(user),
            device: DeviceInfo {
                name: "Test Mac".into(),
                platform: "macOS".into(),
            },
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn sign_in_and_wrong_codes() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    assert_eq!(resp.user_id, ada.id);
    assert!(!resp.has_keypair);
    let wrong = client(&server)
        .sign_in(&SignInRequest {
            username: "ada".into(),
            password: "password-1".into(),
            totp: "000000".into(),
            device: DeviceInfo {
                name: "x".into(),
                platform: "y".into(),
            },
        })
        .await
        .unwrap_err();
    assert_eq!(wrong.code(), Some(ErrorCode::InvalidCredentials));
    assert_eq!(wrong.status(), Some(401));
    // Nothing secret in the error text.
    assert!(!wrong.to_string().contains("password-1"));
}

#[tokio::test]
async fn refresh_persists_the_rotated_token_before_using_it() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let sink = Arc::new(Sink::default());
    let session = Session::resume(client(&server), resp.refresh.clone(), sink.clone());
    let access = session.access().await.unwrap();
    let saved = sink.saved.lock().unwrap().clone();
    assert_eq!(saved.len(), 1);
    assert_ne!(saved[0], resp.refresh);
    assert_ne!(access.as_str(), resp.access);
    // The cached token is reused while it is fresh.
    assert_eq!(session.access().await.unwrap(), access);
    // A save that fails withholds the new access token, then retries.
    let refused = session.refresh_after(&access);
    *sink.fail.lock().unwrap() = true;
    let err = refused.await.unwrap_err();
    assert!(matches!(err, ClientError::Persist(_)));
    assert!(matches!(
        session.access().await.unwrap_err(),
        ClientError::Persist(_)
    ));
    *sink.fail.lock().unwrap() = false;
    let next = session.access().await.unwrap();
    let saved = sink.saved.lock().unwrap().clone();
    assert_eq!(saved.len(), 2);
    // The token saved last is the one the server now expects.
    let list = client(&server).vaults(&next).await.unwrap();
    assert!(list.vaults.is_empty());
    let again = Session::resume(client(&server), saved[1].clone(), Arc::new(Sink::default()));
    assert!(again.access().await.is_ok());
}

#[tokio::test]
async fn concurrent_refreshes_are_single_flight() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let sink = Arc::new(Sink::default());
    let session = Arc::new(Session::signed_in(client(&server), &resp, sink.clone()));
    let stale = resp.access.clone();
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (s, stale) = (session.clone(), stale.clone());
            tokio::spawn(async move { s.refresh_after(&stale).await.unwrap() })
        })
        .collect();
    let mut tokens = Vec::new();
    for t in tasks {
        tokens.push(t.await.unwrap());
    }
    assert!(tokens.windows(2).all(|w| w[0] == w[1]));
    assert_eq!(sink.saved.lock().unwrap().len(), 1);
    // Still signed in: no spent token was presented.
    assert!(client(&server).vaults(&tokens[0]).await.is_ok());
}

#[tokio::test]
async fn an_expired_access_token_is_refreshed_and_retried() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let sink = Arc::new(Sink::default());
    let session = Session::signed_in(client(&server), &resp, sink.clone());
    // The server's clock passes the access lifetime; ours doesn't.
    server.clock.advance(2 * 3600);
    let list = session
        .call(|access| {
            let api = client(&server);
            async move { api.vaults(&access).await }
        })
        .await
        .unwrap();
    assert!(list.vaults.is_empty());
    assert_eq!(sink.saved.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_retry_ends_the_session_only_for_terminal_codes() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    for code in [ErrorCode::Unauthorized, ErrorCode::DeviceRevoked] {
        let resp = sign_in(&server, &ada).await;
        let sink = Arc::new(Sink::default());
        let session = Session::signed_in(client(&server), &resp, sink.clone());
        let calls = std::cell::Cell::new(0);
        let err = session
            .call(|_| {
                let n = calls.get();
                calls.set(n + 1);
                let code = if n == 0 {
                    ErrorCode::Unauthorized
                } else {
                    code
                };
                async move {
                    Err::<(), _>(ClientError::Api {
                        status: 401,
                        error: halo_server_api::ApiError::new(code, "refused"),
                    })
                }
            })
            .await
            .unwrap_err();
        assert_eq!(calls.get(), 2);
        assert_eq!(sink.saved.lock().unwrap().len(), 1);
        assert_eq!(
            session.is_signed_out().await,
            code == ErrorCode::DeviceRevoked
        );
        if code == ErrorCode::Unauthorized {
            assert_eq!(err.code(), Some(code));
        } else {
            assert!(matches!(
                err,
                ClientError::SignedOut(Some(ErrorCode::DeviceRevoked))
            ));
        }
    }
}

#[tokio::test]
async fn a_revoked_device_is_signed_out() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let session = Session::signed_in(client(&server), &resp, Arc::new(Sink::default()));
    halo_server::admin::revoke_device(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        resp.device_id,
    )
    .await
    .unwrap();
    let err = session
        .call(|access| {
            let api = client(&server);
            async move { api.vaults(&access).await }
        })
        .await
        .unwrap_err();
    assert!(err.is_signed_out(), "{err:?}");
    assert!(session.is_signed_out().await);
    assert!(session.access().await.unwrap_err().is_signed_out());
}

#[tokio::test]
async fn an_idle_device_is_signed_out() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let session = Session::resume(client(&server), resp.refresh, Arc::new(Sink::default()));
    server.clock.advance(31 * 86_400);
    let err = session.access().await.unwrap_err();
    assert_eq!(err, ClientError::SignedOut(Some(ErrorCode::IdleExpired)));
}

#[tokio::test]
async fn sign_out_and_password_change() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let api = client(&server);
    api.change_password(
        &resp.access,
        &ChangePasswordRequest {
            current: "password-1".into(),
            new: "password-2".into(),
            totp: server.totp(&ada),
        },
    )
    .await
    .unwrap();
    api.sign_out(&resp.access).await.unwrap();
    let err = api.refresh(&resp.refresh).await.unwrap_err();
    assert!(
        err.code().is_some_and(ErrorCode::requires_sign_in),
        "{err:?}"
    );
}

/// A raw HTTP server that answers every request with `reply`.
async fn fake_server(reply: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_newer_major_version_pauses() {
    let url = fake_server(
        "HTTP/1.1 200 OK\r\nHalo-Api: 5.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
    )
    .await;
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    let err = api.vaults("t").await.unwrap_err();
    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 5));
    // A newer minor is fine.
    let url = fake_server(
        "HTTP/1.1 200 OK\r\nHalo-Api: 4.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
    )
    .await;
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    assert!(api.vaults("t").await.unwrap().vaults.is_empty());
}

#[tokio::test]
async fn a_proxys_own_404_or_403_is_not_a_halo_answer() {
    for status in ["404 Not Found", "403 Forbidden"] {
        let reply: &'static str = Box::leak(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<h1>nope</h1>"
            )
            .into_boxed_str(),
        );
        let url = fake_server(reply).await;
        let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
        let err = api.vaults("t").await.unwrap_err();
        assert!(matches!(err, ClientError::Protocol(_)), "{status}: {err:?}");
        assert_eq!(err.code(), None);
    }
    // JSON shaped like a Halo error, but no Halo-Api header: still not the server.
    let url = fake_server(
        "HTTP/1.1 404 Not Found\r\nContent-Length: 37\r\nConnection: close\r\n\r\n{\"code\":\"not_found\",\"message\":\"gone\"}",
    )
    .await;
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    assert!(matches!(
        api.vaults("t").await.unwrap_err(),
        ClientError::Protocol(_)
    ));
}

#[tokio::test]
async fn a_device_renames_itself() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    client(&server)
        .rename_device(&resp.access, "Desk Mac")
        .await
        .unwrap();
    let devices = halo_server::admin::list_devices(&server.state)
        .await
        .unwrap();
    assert_eq!(devices[0].device.name, "Desk Mac");
}

/// What the refresh proxy does with each `/auth/refresh` in turn (then passes).
#[derive(Clone, Copy, Debug)]
enum Mode {
    /// Forward, then hold the server's reply this long.
    Slow(Duration),
    /// Forward, then drop the reply (the server did rotate).
    Lose,
}

/// A raw HTTP proxy in front of the server that delays or drops refresh replies.
async fn refresh_proxy(upstream: std::net::SocketAddr, modes: Vec<Mode>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let modes = Arc::new(Mutex::new(modes.into_iter()));
    tokio::spawn(async move {
        while let Ok((mut down, _)) = listener.accept().await {
            let modes = modes.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let Ok(n) = down.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let mut up = tokio::net::TcpStream::connect(upstream).await.unwrap();
                up.write_all(&request).await.unwrap();
                let mut reply = Vec::new();
                let _ = up.read_to_end(&mut reply).await;
                if request.starts_with(b"POST /api/v1/auth/refresh") {
                    let mode = modes.lock().unwrap().next();
                    match mode {
                        Some(Mode::Slow(d)) => tokio::time::sleep(d).await,
                        Some(Mode::Lose) => return,
                        None => {}
                    }
                }
                let _ = down.write_all(&reply).await;
            });
        }
    });
    format!("http://{addr}")
}

fn quick_refresh() -> RefreshTiming {
    RefreshTiming {
        request_timeout: Duration::from_millis(400),
        window: Duration::from_secs(5),
        backoff: Duration::from_millis(100),
    }
}

async fn session_via(server: &TestServer, url: &str, sink: Arc<Sink>) -> (Session, SignInResponse) {
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(server, &ada).await;
    let api = ApiClient::new(ServerUrl::parse(url).unwrap());
    let session =
        Session::resume(api, resp.refresh.clone(), sink).with_refresh_timing(quick_refresh());
    (session, resp)
}

#[tokio::test]
async fn a_slow_or_lost_refresh_reply_is_retried_with_the_same_token_in_the_grace_window() {
    for mode in [Mode::Slow(Duration::from_millis(1500)), Mode::Lose] {
        let server = TestServer::start().await;
        let url = refresh_proxy(server.addr, vec![mode]).await;
        let sink = Arc::new(Sink::default());
        let (session, _) = session_via(&server, &url, sink.clone()).await;
        let access = session.access().await.unwrap();
        assert!(!session.refresh_outcome_unknown().await);
        // The server rotated twice (the lost reply, then the grace retry); only
        // the token that came back was saved, and it is the live one.
        let saved = sink.saved.lock().unwrap().clone();
        assert_eq!(saved.len(), 1, "{mode:?}");
        assert!(client(&server).vaults(&access).await.is_ok());
        let again = Session::resume(client(&server), saved[0].clone(), Arc::new(Sink::default()));
        assert!(again.access().await.is_ok(), "{mode:?}");
    }
}

#[tokio::test]
async fn retries_stop_inside_the_window_and_the_outcome_stays_unknown() {
    let server = TestServer::start().await;
    let url = refresh_proxy(server.addr, vec![Mode::Lose; 20]).await;
    let sink = Arc::new(Sink::default());
    let (session, _) = session_via(&server, &url, sink.clone()).await;
    let started = tokio::time::Instant::now();
    let err = session.access().await.unwrap_err();
    assert!(err.is_offline(), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(session.refresh_outcome_unknown().await);
    assert!(sink.saved.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancelling_a_caller_mid_refresh_keeps_the_rotated_token() {
    let server = TestServer::start().await;
    let url = refresh_proxy(server.addr, vec![Mode::Slow(Duration::from_millis(500))]).await;
    let sink = Arc::new(Sink::default());
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada).await;
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    let timing = RefreshTiming {
        request_timeout: Duration::from_secs(5),
        ..quick_refresh()
    };
    let session =
        Arc::new(Session::signed_in(api, &resp, sink.clone()).with_refresh_timing(timing));
    let caller = {
        let (s, stale) = (session.clone(), resp.access.clone());
        tokio::spawn(async move { s.refresh_after(&stale).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    // The refresh finished on its own: the next caller gets its token.
    let access = session.access().await.unwrap();
    assert_ne!(access.as_str(), resp.access);
    assert_eq!(sink.saved.lock().unwrap().len(), 1);
    assert!(client(&server).vaults(&access).await.is_ok());
}

#[tokio::test]
async fn proxies_and_closed_ports_read_as_unreachable() {
    let url = fake_server(
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad",
    )
    .await;
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    assert!(api.vaults("t").await.unwrap_err().is_offline());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap())
        .with_timeout(Duration::from_secs(2));
    assert!(api.vaults("t").await.unwrap_err().is_offline());
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused() {
    use std::sync::Arc as A;
    use tokio::net::TcpListener;
    use tokio_rustls::rustls::crypto::ring;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio_rustls::rustls::ServerConfig;
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let config = ServerConfig::builder_with_provider(A::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(A::new(config));
    tokio::spawn(async move {
        if let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });
    let api = ApiClient::new(ServerUrl::parse(&format!("https://localhost:{port}")).unwrap());
    let err = api.vaults("t").await.unwrap_err();
    assert!(matches!(err, ClientError::Certificate(_)), "{err:?}");
}

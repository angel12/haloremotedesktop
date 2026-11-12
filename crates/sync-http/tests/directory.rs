//! Directory sign-in, the directory calls, the refresh outcomes and the
//! `pending_grants` event, against an in-process server and
//! `halo-ldap-testserver`.

mod common;

use std::sync::Arc;

use common::{blob, client, eventually, keys_for, quick, Member, Observer, Sink};
use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
use halo_server::store;
use halo_server::testing::TestServer;
use halo_server_api::{
    AppendLogRequest, Blob, DeviceInfo, EnrolTotpRequest, ErrorCode, KeyPair, SignInRequest,
};
use halo_server_auth::{totp_at, TotpSecret};
use halo_server_ldap::{LdapSettings, Preset};
use halo_sync_http::{ClientError, ServerSync, Session, SignInAnswer, SyncState};
use halo_vault_log::{EntryBody, Role, Rule, Scope};
use tokio::runtime::Handle;
use uuid::Uuid;

/// Past the server's directory re-check interval (the access lifetime).
const STALE: i64 = 3601;

struct Env {
    server: TestServer,
    ldap: LdapTestServer,
    dir: Directory,
}

async fn env(require_totp: bool) -> Env {
    let server = TestServer::start().await;
    let dir = Directory::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = require_totp;
    save(&server, &s).await;
    Env { server, ldap, dir }
}

async fn save(server: &TestServer, s: &LdapSettings) {
    let s = s.clone();
    server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &s))
        .await
        .unwrap();
    server.state.reload_directory().await.unwrap();
}

fn request(username: &str, password: &str, totp: &str) -> SignInRequest {
    SignInRequest {
        username: username.into(),
        password: password.into(),
        totp: totp.into(),
        device: DeviceInfo {
            name: "Test Mac".into(),
            platform: "macOS".into(),
        },
    }
}

fn code(server: &TestServer, secret_base32: &str) -> String {
    let secret = TotpSecret::from_base32(secret_base32).unwrap();
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), server.state.now() as u64)
    )
}

/// Signs `dana` in (TOTP not required).
async fn dana(server: &TestServer) -> halo_server_api::SignInResponse {
    match client(server)
        .sign_in_answer(&request("dana", SEED_PASSWORD, ""))
        .await
        .unwrap()
    {
        SignInAnswer::SignedIn(r) => r,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn sign_in_answers_enrolment_then_totp_required_then_signed_in() {
    let e = env(true).await;
    let api = client(&e.server);
    let SignInAnswer::TotpEnrolment(info) = api
        .sign_in_answer(&request("dana", SEED_PASSWORD, ""))
        .await
        .unwrap()
    else {
        panic!("expected an enrolment");
    };
    assert!(info.otpauth_uri.contains(&info.secret_base32));
    // The enrolment's own debug output hides the secret.
    assert!(!format!("{info:?}").contains(&info.secret_base32));

    let enrolled = api
        .enrol_totp(&EnrolTotpRequest {
            enrolment_token: info.token.clone(),
            totp: code(&e.server, &info.secret_base32),
            device: DeviceInfo {
                name: "Test Mac".into(),
                platform: "macOS".into(),
            },
        })
        .await
        .unwrap();
    assert!(!enrolled.access.is_empty() && !enrolled.has_keypair);

    // Enrolled: a sign-in without a code now asks for one.
    assert_eq!(
        api.sign_in_answer(&request("dana", SEED_PASSWORD, ""))
            .await
            .unwrap(),
        SignInAnswer::TotpRequired
    );
    // The enrolment's code is spent for this step: the next one works.
    e.server.clock.advance(30);
    let answer = api
        .sign_in_answer(&request(
            "dana",
            SEED_PASSWORD,
            &code(&e.server, &info.secret_base32),
        ))
        .await
        .unwrap();
    assert!(matches!(answer, SignInAnswer::SignedIn(_)));

    // A wrong password stays an ordinary error; the token is single use.
    let err = api
        .sign_in_answer(&request("dana", "nope", ""))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::InvalidCredentials));
    let err = api
        .enrol_totp(&EnrolTotpRequest {
            enrolment_token: info.token,
            totp: code(&e.server, &info.secret_base32),
            device: DeviceInfo {
                name: "x".into(),
                platform: "y".into(),
            },
        })
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::EnrolmentExpired));
}

#[tokio::test]
async fn local_sign_in_is_unchanged_by_the_answer_method() {
    let e = env(false).await;
    let ada = e.server.add_user("ada", "password-1").await;
    let answer = client(&e.server)
        .sign_in_answer(&request("ada", "password-1", &e.server.totp(&ada)))
        .await
        .unwrap();
    assert!(matches!(answer, SignInAnswer::SignedIn(r) if r.user_id == ada.id));
}

#[tokio::test]
async fn refresh_with_the_directory_down_keeps_the_session_and_recovers() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let sink = Arc::new(Sink::default());
    let session = Session::resume(client(&e.server), first.refresh.clone(), sink.clone());
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE);
    let err = session.access().await.unwrap_err();
    assert_eq!(err, ClientError::DirectoryUnavailable);
    assert!(err.is_directory_unavailable() && !err.is_offline());
    assert!(!session.is_signed_out().await);
    assert!(sink.saved.lock().unwrap().is_empty(), "nothing rotated");
    // Still down: the same answer, still signed in.
    assert_eq!(
        session.access().await.unwrap_err(),
        ClientError::DirectoryUnavailable
    );
    // Back: the very same refresh token is accepted.
    e.ldap.set_unreachable(false);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    session.access().await.unwrap();
    assert_eq!(sink.saved.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn refresh_after_the_directory_is_switched_off_signs_out() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let session = Session::resume(
        client(&e.server),
        first.refresh.clone(),
        Arc::new(Sink::default()),
    );
    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    off.enabled = false;
    save(&e.server, &off).await;
    let err = session.access().await.unwrap_err();
    assert_eq!(
        err,
        ClientError::SignedOut(Some(ErrorCode::DirectoryDisabled))
    );
    assert!(session.is_signed_out().await);
    // Stays signed out without asking the server again.
    assert!(session.access().await.unwrap_err().is_signed_out());
}

#[tokio::test]
async fn a_user_the_directory_disabled_is_signed_out_at_refresh() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let session = Session::resume(
        client(&e.server),
        first.refresh.clone(),
        Arc::new(Sink::default()),
    );
    e.dir.set_disabled("dana", true);
    e.server.clock.advance(STALE);
    let err = session.access().await.unwrap_err();
    assert!(err.is_signed_out(), "{err:?}");
    assert!(session.is_signed_out().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_driver_reports_the_directory_down_and_recovers() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let session = Arc::new(Session::resume(
        client(&e.server),
        first.refresh.clone(),
        Arc::new(Sink::default()),
    ));
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE);
    let observer = Arc::new(Observer::default());
    let sync = ServerSync::start(&Handle::current(), session, observer.clone(), quick());
    let host = client(&e.server).url().host().to_owned();
    eventually("directory unavailable", || {
        sync.state() == SyncState::DirectoryUnavailable { host: host.clone() }
    })
    .await;
    assert!(sync.halted().is_none(), "the session stays");
    e.ldap.set_unreachable(false);
    eventually("synced again", || sync.state() == SyncState::Synced).await;
}

#[tokio::test]
async fn the_three_directory_reads() {
    let e = env(false).await;
    let ada = Member::new(&e.server, "ada").await;
    let vault = ada.create_vault().await;
    let group = format!("cn=halo-ops,ou=groups,{}", e.dir.base_dn());

    let groups = ada
        .api
        .directory_groups(ada.access(), "halo-o")
        .await
        .unwrap();
    assert!(groups
        .groups
        .iter()
        .any(|g| g.dn == group && g.name == "halo-ops"));
    assert!(groups.groups.iter().all(|g| g.name.starts_with("halo-o")));

    assert!(ada
        .api
        .rules(ada.access(), vault)
        .await
        .unwrap()
        .rules
        .is_empty());
    let rule = Rule {
        id: Uuid::from_u128(1),
        group_dn: group.clone(),
        group_name: "halo-ops".into(),
        role: Role::Viewer,
        scope: Scope::None,
    };
    let entry = ada.entry(vault, EntryBody::RuleAdd { rule }).await;
    ada.api
        .append_log(
            ada.access(),
            vault,
            &AppendLogRequest {
                escrow: None,
                entry: blob(&entry),
                grant: None,
            },
        )
        .await
        .unwrap();
    let rules = ada.api.rules(ada.access(), vault).await.unwrap().rules;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].group_dn, group);
    assert_eq!(rules[0].rule_id, Uuid::from_u128(1));

    // dana (in halo-ops) signs in and sets up a key pair: pending.
    assert!(ada
        .api
        .pending_grants(ada.access(), vault)
        .await
        .unwrap()
        .pending
        .is_empty());
    let d = dana(&e.server).await;
    put_keys(&e.server, &d).await;
    let pending = ada
        .api
        .pending_grants(ada.access(), vault)
        .await
        .unwrap()
        .pending;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].username, "dana");
    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(1)]);
}

async fn put_keys(server: &TestServer, who: &halo_server_api::SignInResponse) {
    let keys = keys_for(who.user_id);
    let public = keys.public();
    client(server)
        .put_key_pair(
            &who.access,
            &KeyPair {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                wrapped_by_passphrase: Blob(vec![3; 120]),
                wrapped_by_recovery: Blob(vec![4; 120]),
            },
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pending_grants_event_reaches_the_observer() {
    let e = env(false).await;
    let ada = Member::new(&e.server, "ada").await;
    let vault = ada.create_vault().await;
    let d = dana(&e.server).await;
    put_keys(&e.server, &d).await;
    let observer = Arc::new(Observer::default());
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&e.server),
        observer.clone(),
        quick(),
    );
    eventually("stream ready", || sync.state() == SyncState::Synced).await;
    assert!(observer.pending.lock().unwrap().is_empty());

    let rule = Rule {
        id: Uuid::from_u128(1),
        group_dn: format!("cn=halo-ops,ou=groups,{}", e.dir.base_dn()),
        group_name: "halo-ops".into(),
        role: Role::Viewer,
        scope: Scope::None,
    };
    let entry = ada.entry(vault, EntryBody::RuleAdd { rule }).await;
    ada.api
        .append_log(
            ada.access(),
            vault,
            &AppendLogRequest {
                escrow: None,
                entry: blob(&entry),
                grant: None,
            },
        )
        .await
        .unwrap();
    eventually("pending_grants", || {
        observer.pending.lock().unwrap().contains(&vault)
    })
    .await;
}

#[tokio::test]
async fn a_cool_down_keeps_callers_from_hammering_a_down_directory() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let proxy = common::Proxy::start(e.server.addr).await;
    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&proxy.url).unwrap());
    let session = Session::resume(api, first.refresh.clone(), Arc::new(Sink::default()));
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE);
    for _ in 0..5 {
        assert_eq!(
            session.access().await.unwrap_err(),
            ClientError::DirectoryUnavailable
        );
    }
    assert_eq!(proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst), 1);
    // After the cool-down the next call asks again, and recovery clears it.
    e.ldap.set_unreachable(false);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    session.access().await.unwrap();
    session.access().await.unwrap();
    assert_eq!(proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_driver_does_not_spin_while_the_directory_is_down() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let proxy = common::Proxy::start(e.server.addr).await;
    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&proxy.url).unwrap());
    let session = Arc::new(Session::resume(
        api,
        first.refresh.clone(),
        Arc::new(Sink::default()),
    ));
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE);
    let sync = ServerSync::start(
        &Handle::current(),
        session,
        Arc::new(Observer::default()),
        quick(),
    );
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let n = proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst);
    // One per cool-down (1 s) at most, never one per reconnect attempt.
    assert!((1..=4).contains(&n), "{n} refresh requests in 3 s");
    drop(sync);
}

#[tokio::test]
async fn a_refused_token_then_a_down_directory_surfaces_through_call() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let session = Session::signed_in(client(&e.server), &first, Arc::new(Sink::default()));
    // The access token expires on the server; the directory is down at the refresh.
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE);
    let api = client(&e.server);
    let err = session
        .call(|access| {
            let api = api.clone();
            async move { api.vaults(&access).await }
        })
        .await
        .unwrap_err();
    assert_eq!(err, ClientError::DirectoryUnavailable);
    assert!(!session.is_signed_out().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn directory_disabled_halts_the_driver() {
    let e = env(false).await;
    let first = dana(&e.server).await;
    let session = Arc::new(Session::resume(
        client(&e.server),
        first.refresh.clone(),
        Arc::new(Sink::default()),
    ));
    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    off.enabled = false;
    save(&e.server, &off).await;
    let sync = ServerSync::start(
        &Handle::current(),
        session,
        Arc::new(Observer::default()),
        quick(),
    );
    eventually("signed out", || sync.state() == SyncState::SignedOut).await;
    assert_eq!(sync.halted(), Some(SyncState::SignedOut));
}

/// Answers every request with a Halo 401 `totp_enrolment_required` that has
/// no `enrolment` body.
#[tokio::test]
async fn enrolment_required_without_a_body_is_an_api_error() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let _ = s.read(&mut buf).await;
            let body = r#"{"code":"totp_enrolment_required","message":"enrol"}"#;
            let reply = format!(
                "HTTP/1.1 401 Unauthorized\r\nHalo-Api: 4.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(reply.as_bytes()).await;
        }
    });
    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&url).unwrap());
    let err = api
        .sign_in_answer(&request("dana", "x", ""))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::TotpEnrolmentRequired));
    assert!(matches!(err, ClientError::Api { status: 401, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_grants_for_a_gone_vault_are_not_delivered() {
    let e = env(false).await;
    let ada = Member::new(&e.server, "ada").await;
    let (gone, live) = (ada.create_vault().await, ada.create_vault().await);
    let observer = Arc::new(Observer::default());
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&e.server),
        observer.clone(),
        quick(),
    );
    eventually("stream ready", || sync.state() == SyncState::Synced).await;
    e.server.state.vault_gone(gone, &[ada.id()]);
    eventually("gone", || observer.gone.lock().unwrap().contains(&gone)).await;
    e.server.state.pending_grants_changed(gone, &[ada.id()]);
    e.server.state.pending_grants_changed(live, &[ada.id()]);
    eventually("the live vault's event", || {
        observer.pending.lock().unwrap().contains(&live)
    })
    .await;
    assert!(!observer.pending.lock().unwrap().contains(&gone));
}

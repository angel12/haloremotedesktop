//! Admin services (what the web admin and CLI call), at the service level.

mod common;

use common::{client, create_vault_response, expect_error, sign_in};
use halo_server::admin::{self, AdminError, SetupTarget, VaultDisposition};
use halo_server::store::ServerSettings;
use halo_server::testing::{TestServer, TestUser};
use halo_server::StoreError;
use halo_server_api::{ErrorCode, SignInResponse, SignOutReason, StreamEvent};
use halo_server_auth::{totp_at, TotpSecret, INVITE_TTL_SECS};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const URL: &str = "public_url = \"https://halo.example.com\"";

fn code(server: &TestServer, secret: &TotpSecret) -> String {
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), server.state.now() as u64)
    )
}

fn token_of(url: &str) -> &str {
    url.rsplit(['/', '=']).next().unwrap()
}

async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
    let id = Uuid::new_v4();
    let resp = create_vault_response(server, session, id).await;
    assert_eq!(resp.status(), 201);
    id
}

#[tokio::test]
async fn invite_flow_creates_a_user_who_can_sign_in() {
    let server = TestServer::start_with_config(URL).await;
    let (user, link) = admin::create_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "newbie",
        false,
    )
    .await
    .unwrap();
    assert!(!user.has_password && !user.is_admin);
    assert!(link.url.starts_with("https://halo.example.com/invite/"));
    assert_eq!(link.expires_at, Some(server.state.now() + INVITE_TTL_SECS));
    assert!(!format!("{link:?}").contains(token_of(&link.url)));
    let token = token_of(&link.url).to_string();
    assert_eq!(
        admin::invite_target(&server.state, &token)
            .await
            .unwrap()
            .id,
        user.id
    );
    let users = admin::list_users(&server.state).await.unwrap();
    assert!(users[0].invite_pending);

    let secret = TotpSecret::generate();
    let wrong = format!(
        "{:06}",
        (code(&server, &secret).parse::<u32>().unwrap() + 1) % 1_000_000
    );
    assert!(matches!(
        admin::complete_invite(&server.state, &token, "password-1", &secret, &wrong).await,
        Err(AdminError::WrongCode)
    ));
    assert!(matches!(
        admin::complete_invite(
            &server.state,
            &token,
            "short",
            &secret,
            &code(&server, &secret)
        )
        .await,
        Err(AdminError::WeakPassword(8))
    ));
    let enrolment = code(&server, &secret);
    let done = admin::complete_invite(&server.state, &token, "password-1", &secret, &enrolment)
        .await
        .unwrap();
    assert!(done.has_password && done.has_totp);
    // The enrolment code is used up: it can't sign in.
    let newbie = TestUser {
        id: user.id,
        username: "newbie".into(),
        password: "password-1".into(),
        totp_secret: secret.clone(),
    };
    let mut req = common::sign_in_request(&server, &newbie);
    req.totp = enrolment;
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&req)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert!(matches!(
        admin::complete_invite(
            &server.state,
            &token,
            "password-1",
            &secret,
            &code(&server, &secret)
        )
        .await,
        Err(AdminError::InvalidLink)
    ));
    assert!(matches!(
        admin::invite_target(&server.state, &token).await,
        Err(AdminError::InvalidLink)
    ));
    sign_in(
        &server,
        &TestUser {
            id: user.id,
            username: "newbie".into(),
            password: "password-1".into(),
            totp_secret: secret,
        },
    )
    .await;
}

#[tokio::test]
async fn invites_expire_after_seven_days() {
    let server = TestServer::start().await;
    let (_, link) = admin::create_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "late",
        false,
    )
    .await
    .unwrap();
    server.clock.advance(INVITE_TTL_SECS);
    let secret = TotpSecret::generate();
    let result = admin::complete_invite(
        &server.state,
        token_of(&link.url),
        "password-1",
        &secret,
        &code(&server, &secret),
    )
    .await;
    assert!(matches!(result, Err(AdminError::InvalidLink)));
    assert!(matches!(
        admin::create_user(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            "LATE",
            false
        )
        .await,
        Err(AdminError::Store(StoreError::UsernameTaken))
    ));
}

#[tokio::test]
async fn reissuing_an_invite_clears_credentials_and_signs_out() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let link = admin::reissue_invite(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
    )
    .await
    .unwrap();
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&serde_json::json!({ "refresh": session.refresh }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&common::sign_in_request(&server, &ada))
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    let user = admin::invite_target(&server.state, token_of(&link.url))
        .await
        .unwrap();
    assert!(!user.has_password && !user.has_totp);
    assert!(matches!(
        admin::reissue_invite(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            Uuid::new_v4()
        )
        .await,
        Err(AdminError::NoSuchUser)
    ));
}

#[tokio::test]
async fn the_last_admin_is_protected() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let ada = server.add_user("ada", "password-2").await;
    for result in [
        admin::set_admin(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            false,
        )
        .await,
        admin::set_disabled(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            true,
        )
        .await,
        admin::delete_user(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            VaultDisposition::Keep,
        )
        .await,
    ] {
        assert!(matches!(result, Err(AdminError::LastAdmin)), "{result:?}");
    }
    admin::set_admin(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        true,
    )
    .await
    .unwrap();
    admin::set_admin(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        root.id,
        false,
    )
    .await
    .unwrap();
    assert!(matches!(
        admin::set_admin(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            ada.id,
            false
        )
        .await,
        Err(AdminError::LastAdmin)
    ));
    let users = admin::list_users(&server.state).await.unwrap();
    let flags: Vec<(&str, bool)> = users
        .iter()
        .map(|u| (u.user.username.as_str(), u.user.is_admin))
        .collect();
    assert_eq!(flags, [("ada", true), ("root", false)]);
}

#[tokio::test]
async fn disabled_admins_dont_count_as_the_last_admin() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let spare = server.add_admin("spare", "password-2").await;
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        spare.id,
        true,
    )
    .await
    .unwrap();
    // root is the only admin who can sign in.
    for result in [
        admin::set_admin(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            false,
        )
        .await,
        admin::set_disabled(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            true,
        )
        .await,
        admin::delete_user(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            root.id,
            VaultDisposition::Keep,
        )
        .await,
    ] {
        assert!(matches!(result, Err(AdminError::LastAdmin)), "{result:?}");
    }
    // The disabled one can go.
    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        spare.id,
        VaultDisposition::Keep,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn reset_admin_re_enables_and_signs_out_the_old_devices() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let session = sign_in(&server, &root).await;
    let mut stream = open_stream(&server, &session).await;
    // Disabled directly (the services refuse to disable the last admin).
    server
        .state
        .db()
        .run_blocking(|conn| halo_server::store::set_disabled(conn, root.id, true))
        .unwrap();
    let link = admin::reset_admin_link(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "root",
    )
    .await
    .unwrap();
    let secret = TotpSecret::generate();
    let enrolment = code(&server, &secret);
    let user = admin::complete_setup(
        &server.state,
        token_of(&link.url),
        None,
        "password-new",
        &secret,
        &enrolment,
    )
    .await
    .unwrap();
    assert!(user.is_admin && !user.disabled);
    // The code that confirmed the new secret can't sign in afterwards.
    let renewed = TestUser {
        password: "password-new".into(),
        totp_secret: secret.clone(),
        ..root.clone()
    };
    let mut req = common::sign_in_request(&server, &renewed);
    req.totp = enrolment;
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&req)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&serde_json::json!({ "refresh": session.refresh }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
    sign_in(
        &server,
        &TestUser {
            password: "password-new".into(),
            totp_secret: secret,
            ..root
        },
    )
    .await;
}

#[tokio::test]
async fn a_reset_link_stops_working_if_the_user_is_demoted() {
    let server = TestServer::start().await;
    server.add_admin("root", "password-1").await;
    let other = server.add_admin("other", "password-2").await;
    let link = admin::reset_admin_link(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "other",
    )
    .await
    .unwrap();
    admin::set_admin(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        other.id,
        false,
    )
    .await
    .unwrap();
    assert!(matches!(
        admin::check_setup_token(&server.state, token_of(&link.url)).await,
        Err(AdminError::InvalidLink)
    ));
}

#[tokio::test]
async fn disabling_and_deleting_sign_out_open_streams() {
    let server = TestServer::start().await;
    server.add_admin("root", "password-1").await;
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;
    let mut stream = open_stream(&server, &session).await;
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Disabled
        })
    );
    assert_eq!(next_event(&mut stream).await, None, "closed");
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        false,
    )
    .await
    .unwrap();
    let session = sign_in(&server, &ada).await;
    let mut stream = open_stream(&server, &session).await;
    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        VaultDisposition::Delete,
    )
    .await
    .unwrap();
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Deleted
        })
    );
    assert_eq!(next_event(&mut stream).await, None, "closed");
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Opens `/stream` with the session's access token and waits for `ready`.
async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
    use futures_util::SinkExt;
    let (mut socket, _) = tokio_tungstenite::connect_async(server.stream_url())
        .await
        .unwrap();
    let auth = serde_json::json!({ "access": session.access }).to_string();
    socket.send(Message::Text(auth.into())).await.unwrap();
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::Ready { ready: true })
    );
    socket
}

/// The next text message as an event, skipping pings; `None` once closed.
async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
    use futures_util::StreamExt;
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .ok()??
            .ok()?;
        match message {
            Message::Text(text) => return Some(serde_json::from_str(text.as_str()).unwrap()),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return None,
        }
    }
}

#[tokio::test]
async fn disabling_stops_tokens_and_enabling_restores_sign_in() {
    let server = TestServer::start().await;
    server.add_admin("root", "password-1").await;
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        true,
    )
    .await
    .unwrap();
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
    admin::set_disabled(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        false,
    )
    .await
    .unwrap();
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn devices_are_listed_and_revoked() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let first = sign_in(&server, &ada).await;
    let second = sign_in(&server, &ada).await;
    let devices = admin::list_devices(&server.state).await.unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|d| d.username == "ada"));
    admin::revoke_device(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        first.device_id,
    )
    .await
    .unwrap();
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&first.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
    assert!(matches!(
        admin::revoke_device(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            Uuid::new_v4()
        )
        .await,
        Err(AdminError::NoSuchDevice)
    ));
    assert_eq!(
        admin::sign_out_all(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            ada.id
        )
        .await
        .unwrap(),
        1
    );
    let resp = client()
        .get(server.api("/vaults"))
        .bearer_auth(&second.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
    let users = admin::list_users(&server.state).await.unwrap();
    assert_eq!(users[0].live_devices, 0);
}

#[tokio::test]
async fn deleting_a_user_deletes_or_keeps_their_vaults() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    let ada_session = sign_in(&server, &ada).await;
    let bob_session = sign_in(&server, &bob).await;
    let ada_vault = new_vault(&server, &ada_session).await;
    let bob_vault = new_vault(&server, &bob_session).await;
    let summary = admin::list_users(&server.state).await.unwrap();
    assert_eq!(summary[0].owned_vaults, 1);

    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id,
        VaultDisposition::Delete,
    )
    .await
    .unwrap();
    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        bob.id,
        VaultDisposition::Keep,
    )
    .await
    .unwrap();
    let vaults = admin::list_vaults(&server.state).await.unwrap();
    assert_eq!(vaults.len(), 1);
    assert_eq!(vaults[0].id, bob_vault);
    assert_eq!(vaults[0].owner_username, None);
    assert_ne!(vaults[0].id, ada_vault);
    assert!(admin::list_users(&server.state).await.unwrap().is_empty());
    assert!(matches!(
        admin::delete_user(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            ada.id,
            VaultDisposition::Keep
        )
        .await,
        Err(AdminError::NoSuchUser)
    ));
}

#[tokio::test]
async fn vaults_are_listed_with_sizes_and_deleted() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let vault = new_vault(&server, &session).await;
    let resp = client()
        .post(server.api(&format!("/vaults/{vault}/records")))
        .bearer_auth(&session.access)
        .json(&serde_json::json!({ "records": [
            { "id": "a", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQIDBA", "key_id": 1 }
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let stats = admin::list_vaults(&server.state).await.unwrap();
    assert_eq!(stats[0].owner_username.as_deref(), Some("ada"));
    assert_eq!((stats[0].record_count, stats[0].size_bytes), (1, 4));
    assert_eq!(stats[0].last_change, Some(server.state.now()));
    admin::delete_vault(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
    )
    .await
    .unwrap();
    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
    assert!(matches!(
        admin::delete_vault(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            vault
        )
        .await,
        Err(AdminError::NoSuchVault)
    ));
}

#[tokio::test]
async fn session_settings_reach_new_tokens() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    assert_eq!(
        admin::get_settings(&server.state).await.unwrap(),
        ServerSettings::default()
    );
    let settings = ServerSettings {
        access_ttl_secs: 300,
        idle_limit_days: Some(7),
        passphrase_every_days: Some(30),
        ..ServerSettings::default()
    };
    admin::set_settings(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        settings,
    )
    .await
    .unwrap();
    let session = sign_in(&server, &ada).await;
    assert_eq!(session.expires_at, server.state.now() + 300);
    assert_eq!(session.settings.passphrase_every_days, Some(30));
    assert_eq!(session.settings.idle_limit_days, Some(7));
    let bad = ServerSettings {
        access_ttl_secs: 10,
        ..settings
    };
    assert!(matches!(
        admin::set_settings(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            bad
        )
        .await,
        Err(AdminError::Store(StoreError::InvalidSetting(_)))
    ));
}

#[tokio::test]
async fn first_run_setup_creates_the_first_admin_once() {
    let server = TestServer::start_with_config(URL).await;
    let first = admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .unwrap();
    let second = admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .unwrap();
    assert!(second
        .url
        .starts_with("https://halo.example.com/admin/setup?token="));
    // Each start replaces the previous link.
    assert!(matches!(
        admin::check_setup_token(&server.state, token_of(&first.url)).await,
        Err(AdminError::InvalidLink)
    ));
    let token = token_of(&second.url).to_string();
    assert_eq!(
        admin::check_setup_token(&server.state, &token)
            .await
            .unwrap(),
        SetupTarget::FirstAdmin
    );
    let secret = TotpSecret::generate();
    assert!(matches!(
        admin::complete_setup(
            &server.state,
            &token,
            None,
            "password-1",
            &secret,
            &code(&server, &secret)
        )
        .await,
        Err(AdminError::UsernameRequired)
    ));
    let root = admin::complete_setup(
        &server.state,
        &token,
        Some("root"),
        "password-1",
        &secret,
        &code(&server, &secret),
    )
    .await
    .unwrap();
    assert!(root.is_admin && root.has_totp);
    assert!(matches!(
        admin::check_setup_token(&server.state, &token).await,
        Err(AdminError::InvalidLink)
    ));
    assert!(admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn reset_admin_links_reset_password_and_totp() {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    server.add_user("ada", "password-2").await;
    assert!(matches!(
        admin::reset_admin_link(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            "ada"
        )
        .await,
        Err(AdminError::NotAdmin(_))
    ));
    assert!(matches!(
        admin::reset_admin_link(
            &server.state,
            &halo_server::audit::AuditActor::system(),
            "ghost"
        )
        .await,
        Err(AdminError::NoSuchUser)
    ));
    let link = admin::reset_admin_link(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "ROOT",
    )
    .await
    .unwrap();
    assert_eq!(link.expires_at, Some(server.state.now() + 24 * 3600));
    let token = token_of(&link.url).to_string();
    assert_eq!(
        admin::check_setup_token(&server.state, &token)
            .await
            .unwrap(),
        SetupTarget::ResetAdmin {
            user_id: root.id,
            username: "root".into()
        }
    );
    let secret = TotpSecret::generate();
    admin::complete_setup(
        &server.state,
        &token,
        None,
        "password-new",
        &secret,
        &code(&server, &secret),
    )
    .await
    .unwrap();
    let renewed = TestUser {
        password: "password-new".into(),
        totp_secret: secret,
        ..root
    };
    sign_in(&server, &renewed).await;
    let expired = admin::reset_admin_link(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        "root",
    )
    .await
    .unwrap();
    server.clock.advance(24 * 3600);
    assert!(matches!(
        admin::check_setup_token(&server.state, token_of(&expired.url)).await,
        Err(AdminError::InvalidLink)
    ));
}

/// A new reset link is how a leaked one is revoked: only the newest works.
#[tokio::test]
async fn a_new_reset_admin_link_revokes_the_earlier_one() {
    let server = TestServer::start().await;
    server.add_admin("root", "password-1").await;
    let actor = halo_server::audit::AuditActor::system();
    let first = admin::reset_admin_link(&server.state, &actor, "root")
        .await
        .unwrap();
    let second = admin::reset_admin_link(&server.state, &actor, "root")
        .await
        .unwrap();
    assert!(matches!(
        admin::check_setup_token(&server.state, token_of(&first.url)).await,
        Err(AdminError::InvalidLink)
    ));
    assert!(
        admin::check_setup_token(&server.state, token_of(&second.url))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn the_first_admins_enrolment_code_cannot_sign_in() {
    let server = TestServer::start().await;
    let link = admin::ensure_setup_link(&server.state)
        .await
        .unwrap()
        .unwrap();
    let secret = TotpSecret::generate();
    let enrolment = code(&server, &secret);
    let root = admin::complete_setup(
        &server.state,
        token_of(&link.url),
        Some("root"),
        "password-1",
        &secret,
        &enrolment,
    )
    .await
    .unwrap();
    let root = TestUser {
        id: root.id,
        username: "root".into(),
        password: "password-1".into(),
        totp_secret: secret,
    };
    let mut req = common::sign_in_request(&server, &root);
    req.totp = enrolment;
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&req)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    // The next code works.
    sign_in(&server, &root).await;
}

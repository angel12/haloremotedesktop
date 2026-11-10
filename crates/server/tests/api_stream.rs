//! `/stream` (WebSocket) against an in-process server.

mod common;

use std::time::Duration;

use common::{client, sign_in};
use futures_util::{SinkExt, StreamExt};
use halo_server::testing::TestServer;
use halo_server_api::{
    Blob, CreateVaultRequest, ErrorCode, PushRequest, RecordIn, SignInResponse, SignOutReason,
    StreamEvent,
};
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const WAIT: Duration = Duration::from_secs(5);

async fn connect(server: &TestServer) -> Socket {
    let (socket, response) = tokio_tungstenite::connect_async(server.stream_url())
        .await
        .unwrap();
    assert_eq!(response.headers()["halo-api"], "2.0");
    socket
}

/// The next text message as an event, skipping pings.
async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
    loop {
        let message = tokio::time::timeout(WAIT, socket.next())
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

async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
    let mut socket = connect(server).await;
    let auth = json!({ "access": session.access }).to_string();
    socket.send(Message::Text(auth.into())).await.unwrap();
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::Ready { ready: true })
    );
    socket
}

async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
    let id = Uuid::new_v4();
    let resp = client()
        .post(server.api("/vaults"))
        .bearer_auth(&session.access)
        .json(&CreateVaultRequest {
            id,
            genesis: Blob(Vec::new()),
            wrapped_vk: Blob(vec![1; 48]),
            wrapped_cak: Blob(Vec::new()),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    id
}

async fn push_one(server: &TestServer, session: &SignInResponse, vault: Uuid, id: &str) {
    let resp = client()
        .post(server.api(&format!("/vaults/{vault}/records")))
        .bearer_auth(&session.access)
        .json(&PushRequest {
            records: vec![RecordIn {
                id: id.into(),
                rtype: "host".into(),
                schema: 1,
                base_seq: 0,
                envelope: Blob(vec![2; 8]),
                deleted: false,
                key_id: 1,
            }],
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn a_bad_first_message_is_signed_out() {
    let server = TestServer::start().await;
    let mut socket = connect(&server).await;
    socket
        .send(Message::Text(
            json!({ "access": "nope" }).to_string().into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::InvalidToken
        })
    );
    assert_eq!(next_event(&mut socket).await, None);
    let mut socket = connect(&server).await;
    socket.send(Message::Text("hello".into())).await.unwrap();
    assert!(matches!(
        next_event(&mut socket).await,
        Some(StreamEvent::SignedOut { .. })
    ));
}

#[tokio::test]
async fn pushes_poke_every_device_of_the_member_only() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    let mac = sign_in(&server, &ada).await;
    let phone = sign_in(&server, &ada).await;
    let bobs = sign_in(&server, &bob).await;
    let vault = create_vault(&server, &mac).await;
    let bob_vault = create_vault(&server, &bobs).await;
    let mut phone_stream = open_stream(&server, &phone).await;
    let mut bob_stream = open_stream(&server, &bobs).await;
    assert_eq!(server.state.hub().connection_count(), 2);

    push_one(&server, &mac, vault, "a").await;
    push_one(&server, &mac, vault, "b").await;
    assert_eq!(
        next_event(&mut phone_stream).await,
        Some(StreamEvent::Changed {
            changed: vault,
            seq: 1
        })
    );
    assert_eq!(
        next_event(&mut phone_stream).await,
        Some(StreamEvent::Changed {
            changed: vault,
            seq: 2
        })
    );
    // Bob hears only his own vault.
    push_one(&server, &bobs, bob_vault, "x").await;
    assert_eq!(
        next_event(&mut bob_stream).await,
        Some(StreamEvent::Changed {
            changed: bob_vault,
            seq: 1
        })
    );

    let resp = client()
        .delete(server.api(&format!("/vaults/{vault}")))
        .bearer_auth(&mac.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    assert_eq!(
        next_event(&mut phone_stream).await,
        Some(StreamEvent::VaultGone { vault_gone: vault })
    );
}

#[tokio::test]
async fn revoking_the_device_signs_its_stream_out() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let mac = sign_in(&server, &ada).await;
    let phone = sign_in(&server, &ada).await;
    let mut mac_stream = open_stream(&server, &mac).await;
    let mut phone_stream = open_stream(&server, &phone).await;
    let resp = client()
        .post(server.api("/auth/signout"))
        .bearer_auth(&mac.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    assert_eq!(
        next_event(&mut mac_stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    assert_eq!(next_event(&mut mac_stream).await, None, "closed");
    // Reusing a rotated refresh token (past the retry grace) revokes the phone too.
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": phone.refresh }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    server.clock.advance(61);
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": phone.refresh }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    assert_eq!(
        next_event(&mut phone_stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.state.hub().connection_count(), 0);
}

/// Final review I1: a password change signs out everyone else who knew the
/// old one: the user's other devices (their streams close and their refresh
/// is refused as revoked) and their web admin sessions.
#[tokio::test]
async fn a_password_change_revokes_the_other_devices_and_admin_sessions() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let mac = sign_in(&server, &ada).await;
    let phone = sign_in(&server, &ada).await;
    let mut mac_stream = open_stream(&server, &mac).await;
    let mut phone_stream = open_stream(&server, &phone).await;
    let user = ada.id;
    let admin_sessions = move |conn: &mut rusqlite::Connection| {
        conn.query_row(
            "SELECT COUNT(*) FROM admin_sessions WHERE user_id = ?1",
            [user],
            |row| row.get::<_, i64>(0),
        )
        .map_err(halo_server::StoreError::from)
    };
    let now = server.state.now();
    server
        .state
        .db()
        .run(move |conn| {
            halo_server::store::create_admin_session(
                conn,
                &halo_server_auth::hash_token("admin-cookie"),
                &halo_server::store::AdminSession {
                    user_id: user,
                    csrf: "csrf".into(),
                    expires_at: now + 3600,
                    idle_at: now + 1800,
                },
            )
        })
        .await
        .unwrap();
    assert_eq!(server.state.db().run(admin_sessions).await.unwrap(), 1);

    let resp = client()
        .post(server.api("/me/password"))
        .bearer_auth(&mac.access)
        .json(&json!({ "current": "password-1", "new": "password-2", "totp": server.totp(&ada) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    assert_eq!(
        next_event(&mut phone_stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    assert_eq!(next_event(&mut phone_stream).await, None, "closed");
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": phone.refresh }))
        .send()
        .await
        .unwrap();
    common::expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
    assert_eq!(server.state.db().run(admin_sessions).await.unwrap(), 0);

    // The device that changed it carries on.
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": mac.refresh }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let vault = create_vault(&server, &mac).await;
    push_one(&server, &mac, vault, "after").await;
    assert!(matches!(
        next_event(&mut mac_stream).await,
        Some(StreamEvent::Changed { .. })
    ));
}

#[tokio::test]
async fn the_server_pings_on_its_interval() {
    let server = TestServer::start_with("", Duration::from_millis(100)).await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    let message = tokio::time::timeout(WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(message, Message::Ping(_)), "{message:?}");
}

#[tokio::test]
async fn a_slow_reader_gets_the_queue_then_is_closed() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    let vault = Uuid::new_v4();
    // On this single-threaded runtime the socket task can't drain the queue
    // while this loop runs: the 257th poke finds it full.
    for seq in 1..=300 {
        server.state.vault_changed(vault, seq, &[ada.id]);
    }
    let mut seen = 0;
    while let Some(event) = next_event(&mut socket).await {
        assert_eq!(
            event,
            StreamEvent::Changed {
                changed: vault,
                seq: seen + 1
            }
        );
        seen += 1;
    }
    assert_eq!(seen, 256, "the queue, then the close");
}

#[tokio::test]
async fn a_sign_out_overtakes_a_full_queue() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    for seq in 1..=256 {
        server.state.vault_changed(Uuid::new_v4(), seq, &[ada.id]);
    }
    server
        .state
        .device_signed_out(session.device_id, SignOutReason::Revoked);
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    assert_eq!(next_event(&mut socket).await, None, "closed");
}

#[tokio::test]
async fn the_stream_ends_when_its_access_token_expires() {
    let server = TestServer::start_with("", Duration::from_millis(50)).await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    server.clock.advance(3600);
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::InvalidToken
        })
    );
    assert_eq!(next_event(&mut socket).await, None, "closed");
}

#[tokio::test]
async fn a_silent_client_is_dropped_after_three_pings() {
    let server = TestServer::start_with("", Duration::from_millis(50)).await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    // Not reading means not answering pings.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(next_event(&mut socket).await, None);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.state.hub().connection_count(), 0);
}

#[tokio::test]
async fn oversized_messages_close_the_socket() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let mut socket = open_stream(&server, &session).await;
    let huge = "x".repeat(8192);
    socket.send(Message::Text(huge.into())).await.unwrap();
    // Closed at once (a small message would just keep the stream alive).
    let next = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("the server closes the socket");
    assert!(
        matches!(next, None | Some(Err(_)) | Some(Ok(Message::Close(_)))),
        "{next:?}"
    );
}

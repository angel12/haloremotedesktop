//! Audit events for sign-in, devices and keys (spec §6.2).

mod common;

use common::browser::Browser;
use common::{client, expect_error, sign_in};
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow};
use halo_server::store::{self};
use halo_server::testing::{wrong_totp, TestServer, TestUser};
use halo_server_api::{
    Blob, DeviceInfo, ErrorCode, KeyPair, RefreshResponse, SignInRequest, SignInResponse,
};
use serde_json::{json, Value};

async fn audit_events(server: &TestServer) -> Vec<AuditRow> {
    let mut rows = server
        .state
        .db()
        .run(|conn| audit_store::query(conn, &AuditFilter::default(), None, 10_000))
        .await
        .unwrap();
    rows.reverse();
    rows
}

fn named<'a>(rows: &'a [AuditRow], event: &str) -> Vec<&'a AuditRow> {
    rows.iter().filter(|r| r.event == event).collect()
}

fn details(row: &AuditRow) -> Value {
    serde_json::from_str(&row.details).unwrap()
}

/// The chain is intact and no row holds any of `secrets`.
async fn assert_clean(server: &TestServer, secrets: &[&str]) {
    let rows = audit_events(server).await;
    for row in &rows {
        let fields = [
            Some(row.actor_kind.as_str()),
            row.actor_name.as_deref(),
            row.ip.as_deref(),
            Some(row.event.as_str()),
            row.target_kind.as_deref(),
            row.target_name.as_deref(),
            Some(row.details.as_str()),
        ];
        for text in fields.into_iter().flatten() {
            for secret in secrets {
                assert!(
                    !text.contains(secret),
                    "secret leaked in audit row {}",
                    row.seq
                );
            }
        }
    }
    common::recovery::assert_chain(server).await;
}

fn wrong_code(server: &TestServer, user: &TestUser) -> String {
    wrong_totp(user.totp_secret.as_bytes(), server.state.now())
}

async fn raw_sign_in(
    server: &TestServer,
    username: &str,
    password: &str,
    totp: &str,
) -> reqwest::Response {
    let req = SignInRequest {
        username: username.into(),
        password: password.into(),
        totp: totp.into(),
        device: DeviceInfo {
            name: "Test Mac".into(),
            platform: "macOS".into(),
        },
    };
    client()
        .post(server.api("/auth/signin"))
        .json(&req)
        .send()
        .await
        .unwrap()
}

async fn refresh(server: &TestServer, token: &str) -> reqwest::Response {
    client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": token }))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_good_sign_in_writes_signin_ok() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let code = server.totp(&ada);
    let resp = raw_sign_in(&server, &ada.username, &ada.password, &code).await;
    assert_eq!(resp.status(), 200);
    let session: SignInResponse = resp.json().await.unwrap();
    let rows = audit_events(&server).await;
    let ok = named(&rows, "signin.ok");
    assert_eq!(ok.len(), 1);
    let row = ok[0];
    assert_eq!(row.actor_kind, "user");
    assert_eq!(row.actor_id, Some(ada.id));
    assert_eq!(row.actor_name.as_deref(), Some("ada"));
    assert_eq!(row.device_id, Some(session.device_id));
    assert_eq!(row.ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(row.target_id, Some(ada.id));
    assert_clean(
        &server,
        &["password-1", &session.refresh, &session.access, &code],
    )
    .await;
}

#[tokio::test]
async fn refusals_write_signin_failed_with_a_reason() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;

    let resp = raw_sign_in(&server, "ada", "wrong-password-x", &server.totp(&ada)).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    server.clock.advance(5);
    let code = wrong_code(&server, &ada);
    let resp = raw_sign_in(&server, "ada", "password-1", &code).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    server.clock.advance(5);
    let long_name = "n".repeat(100);
    let resp = raw_sign_in(&server, &long_name, "password-1", "000000").await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    server.clock.advance(5);
    let resp = raw_sign_in(&server, "nobody", "password-1", "000000").await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    server.clock.advance(5);
    let id = bob.id;
    server
        .state
        .db()
        .run_blocking(move |conn| store::set_disabled(conn, id, true))
        .unwrap();
    let resp = raw_sign_in(&server, "bob", "password-2", &server.totp(&bob)).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;

    let rows = audit_events(&server).await;
    let failed = named(&rows, "signin.failed");
    let reasons: Vec<String> = failed
        .iter()
        .map(|r| details(r)["reason"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        reasons,
        [
            "password",
            "totp",
            "unknown_user",
            "unknown_user",
            "disabled"
        ]
    );
    assert_eq!(failed[0].actor_id, Some(ada.id));
    assert_eq!(failed[0].target_id, Some(ada.id));
    assert_eq!(failed[0].actor_kind, "user");
    assert_eq!(failed[0].ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(failed[1].actor_id, Some(ada.id));
    // An unknown name: no id, the typed name, cut to 64 characters.
    assert_eq!(failed[2].actor_id, None);
    assert_eq!(failed[2].target_id, None);
    assert_eq!(
        failed[2].actor_name.as_deref(),
        Some("n".repeat(64).as_str())
    );
    assert_eq!(failed[3].actor_name.as_deref(), Some("nobody"));
    assert_eq!(failed[4].actor_id, Some(bob.id));
    assert!(named(&rows, "signin.ok").is_empty());
    assert_clean(
        &server,
        &["password-1", "password-2", "wrong-password-x", &code],
    )
    .await;
}

#[tokio::test]
async fn throttled_attempts_are_counted_not_written() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    for _ in 0..10 {
        let resp = raw_sign_in(&server, "ada", "wrong-password-x", &server.totp(&ada)).await;
        assert!(matches!(resp.status().as_u16(), 401 | 429));
    }
    let rows = audit_events(&server).await;
    let written = named(&rows, "signin.failed").len();
    assert_eq!(written, 4, "rows written before the throttle holds");
    let drained = server
        .state
        .throttle_summary()
        .drain(server.state.now() + 3_600);
    assert_eq!(
        drained,
        vec![("user:ada".to_string(), (10 - written) as u64)]
    );
    assert_clean(&server, &["wrong-password-x"]).await;
}

#[tokio::test]
async fn refresh_reuse_and_idle_expiry_are_recorded() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let first = sign_in(&server, &ada).await;
    server.clock.advance(60);
    let second: RefreshResponse = refresh(&server, &first.refresh).await.json().await.unwrap();
    let third: RefreshResponse = refresh(&server, &second.refresh)
        .await
        .json()
        .await
        .unwrap();
    expect_error(
        refresh(&server, &first.refresh).await,
        401,
        ErrorCode::RefreshReused,
    )
    .await;
    let rows = audit_events(&server).await;
    let reuse = named(&rows, "refresh.reuse");
    assert_eq!(reuse.len(), 1);
    assert_eq!(reuse[0].actor_id, Some(ada.id));
    assert_eq!(reuse[0].device_id, Some(first.device_id));
    assert_eq!(reuse[0].ip.as_deref(), Some("127.0.0.1"));

    let again = sign_in(&server, &ada).await;
    server.clock.advance(30 * 86_400 + 1);
    expect_error(
        refresh(&server, &again.refresh).await,
        401,
        ErrorCode::IdleExpired,
    )
    .await;
    let rows = audit_events(&server).await;
    let idle = named(&rows, "device.idle_expired");
    assert_eq!(idle.len(), 1);
    assert_eq!(idle[0].device_id, Some(again.device_id));
    assert_eq!(idle[0].actor_id, Some(ada.id));
    assert_clean(
        &server,
        &[
            &first.refresh,
            &second.refresh,
            &third.refresh,
            &again.refresh,
        ],
    )
    .await;
}

#[tokio::test]
async fn signout_password_keys_and_passphrase_are_recorded() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let a = sign_in(&server, &ada).await;
    let b = sign_in(&server, &ada).await;
    let c = client();

    let pair = KeyPair {
        public_x25519: Blob(vec![1; 32]),
        public_ed25519: Blob(vec![2; 32]),
        wrapped_by_passphrase: Blob(vec![3; 120]),
        wrapped_by_recovery: Blob(vec![4; 120]),
    };
    let resp = c
        .put(server.api("/me/keypair"))
        .bearer_auth(&a.access)
        .json(&pair)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    // A second upload is refused and writes nothing.
    let resp = c
        .put(server.api("/me/keypair"))
        .bearer_auth(&a.access)
        .json(&pair)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 409);
    let resp = c
        .post(server.api("/me/keypair/passphrase"))
        .bearer_auth(&a.access)
        .json(&json!({ "wrapped_by_passphrase": Blob(vec![42; 64]) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    server.clock.advance(31);
    let resp = c
        .post(server.api("/me/password"))
        .bearer_auth(&a.access)
        .json(&json!({ "current": "password-1", "new": "password-22", "totp": server.totp(&ada) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    let resp = c
        .post(server.api("/auth/signout"))
        .bearer_auth(&a.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);

    let rows = audit_events(&server).await;
    let one = |event: &str| {
        let found = named(&rows, event);
        assert_eq!(found.len(), 1, "{event}");
        found[0]
    };
    let keypair = one("keypair.created");
    assert_eq!(
        (keypair.actor_id, keypair.device_id),
        (Some(ada.id), Some(a.device_id))
    );
    assert_eq!(one("passphrase.changed").device_id, Some(a.device_id));
    let changed = one("password.changed");
    assert_eq!(changed.actor_id, Some(ada.id));
    assert_eq!(changed.device_id, Some(a.device_id));
    let revoked = one("device.revoked");
    assert_eq!(revoked.target_id, Some(b.device_id));
    assert_eq!(revoked.target_kind.as_deref(), Some("device"));
    assert_eq!(details(revoked)["reason"], "password_changed");
    let out = one("signout");
    assert_eq!(out.device_id, Some(a.device_id));
    assert_eq!(out.actor_id, Some(ada.id));
    assert!(changed.seq < revoked.seq, "password.changed comes first");
    assert_clean(
        &server,
        &[
            "password-1",
            "password-22",
            &a.refresh,
            &b.refresh,
            &a.access,
        ],
    )
    .await;
}

#[tokio::test]
async fn web_admin_sign_in_is_recorded() {
    let server = TestServer::start().await;
    let admin = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    let page = browser.get("/admin/signin").await;
    let csrf = page.field("csrf");
    let code = wrong_code(&server, &admin);
    let page = browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "root"),
                ("password", "password-1"),
                ("code", &code),
            ],
        )
        .await;
    assert_eq!(page.status, 401);
    server.clock.advance(10);
    browser.sign_in(&server, &admin).await;
    let rows = audit_events(&server).await;
    let failed = named(&rows, "admin.signin.failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(details(failed[0])["reason"], "totp");
    assert_eq!(failed[0].actor_kind, "admin");
    assert_eq!(failed[0].actor_id, Some(admin.id));
    let ok = named(&rows, "admin.signin.ok");
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].actor_kind, "admin");
    assert_eq!(ok[0].actor_id, Some(admin.id));
    assert_eq!(ok[0].actor_name.as_deref(), Some("root"));
    assert_eq!(ok[0].ip.as_deref(), Some("127.0.0.1"));
    assert!(named(&rows, "signin.ok").is_empty());
    assert_clean(&server, &["password-1", &code]).await;
}

#[tokio::test]
async fn a_non_admin_at_the_web_sign_in_is_recorded_as_not_admin() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let mut browser = Browser::new(&server);
    let csrf = browser.get("/admin/signin").await.field("csrf");
    let code = server.totp(&ada);
    let page = browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "ada"),
                ("password", "password-1"),
                ("code", &code),
            ],
        )
        .await;
    assert_eq!(page.status, 403);
    let rows = audit_events(&server).await;
    let failed = named(&rows, "admin.signin.failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(details(failed[0])["reason"], "not_admin");
    assert_eq!(failed[0].actor_kind, "user");
    assert_eq!(failed[0].actor_id, Some(ada.id));
    assert_eq!(failed[0].actor_name.as_deref(), Some("ada"));
    assert_eq!(failed[0].target_id, Some(ada.id));
    assert_eq!(failed[0].ip.as_deref(), Some("127.0.0.1"));
    assert!(named(&rows, "admin.signin.ok").is_empty());
    assert_clean(&server, &["password-1", &code]).await;
}

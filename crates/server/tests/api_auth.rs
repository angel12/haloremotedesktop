//! `/auth`, `/invite`, `/me` and `/healthz` against an in-process server.

mod common;

use common::{client, expect_error, sign_in, sign_in_request};
use halo_server::store;
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    Blob, ErrorCode, InviteInfo, KeyPair, RefreshResponse, SignInRequest, SignInResponse,
    MAX_BODY_BYTES,
};
use halo_server_auth::{hash_token, new_token, INVITE_TTL_SECS};
use reqwest::StatusCode;
use serde_json::json;

#[tokio::test]
async fn healthz_and_unknown_routes_carry_the_api_header() {
    let server = TestServer::start().await;
    let resp = client()
        .get(format!("{}/healthz", server.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["halo-api"], "3.0");
    assert_eq!(resp.text().await.unwrap(), "ok");
    let resp = client().get(server.api("/nope")).send().await.unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
}

#[tokio::test]
async fn sign_in_returns_tokens_settings_and_key_pair_state() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    assert_eq!(session.user_id, ada.id);
    assert_eq!(session.expires_at, server.state.now() + 3600);
    assert_eq!(session.settings.access_ttl_secs, 3600);
    assert_eq!(session.settings.idle_limit_days, Some(30));
    assert_eq!(session.settings.passphrase_every_days, None);
    assert!(!session.has_keypair);
    assert_ne!(session.access, session.refresh);
    // Only hashes are stored.
    let refresh_hash = hash_token(&session.refresh);
    let device = server
        .state
        .db()
        .run_blocking(|conn| store::device_by_refresh(conn, &refresh_hash))
        .unwrap()
        .unwrap();
    assert_eq!(
        (device.name.as_str(), device.platform.as_str()),
        ("Test Mac", "macOS")
    );
    assert_eq!(device.last_ip.as_deref(), Some("127.0.0.1"));
}

#[tokio::test]
async fn wrong_credentials_back_off_per_username() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    for _ in 0..4 {
        let mut req = sign_in_request(&server, &ada);
        req.password = "wrong-password".into();
        let resp = client()
            .post(server.api("/auth/signin"))
            .json(&req)
            .send()
            .await
            .unwrap();
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&sign_in_request(&server, &ada))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers()["retry-after"], "2");
    let err = expect_error(resp, 429, ErrorCode::Throttled).await;
    assert_eq!(err.retry_after, Some(2));
    server.clock.advance(2);
    sign_in(&server, &ada).await;
}

async fn sign_in_with_code(server: &TestServer, ada: &TestUser, code: &str) -> reqwest::Response {
    let mut req = sign_in_request(server, ada);
    req.totp = code.to_string();
    client()
        .post(server.api("/auth/signin"))
        .json(&req)
        .send()
        .await
        .unwrap()
}

fn wrong_code(server: &TestServer, ada: &TestUser) -> String {
    let good: u32 = server.totp(ada).parse().unwrap();
    format!("{:06}", (good + 1) % 1_000_000)
}

#[tokio::test]
async fn wrong_codes_back_off_like_wrong_passwords_and_five_lock() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let wrong = wrong_code(&server, &ada);
    for _ in 0..4 {
        let resp = sign_in_with_code(&server, &ada, &wrong).await;
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    // Same backoff as four wrong passwords: the response can't tell them apart.
    let resp = sign_in_with_code(&server, &ada, &server.totp(&ada)).await;
    let err = expect_error(resp, 429, ErrorCode::Throttled).await;
    assert_eq!(err.retry_after, Some(2));
    server.clock.advance(2);
    let resp = sign_in_with_code(&server, &ada, &wrong).await;
    let err = expect_error(resp, 429, ErrorCode::TotpLocked).await;
    assert_eq!(err.retry_after, Some(900));
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&sign_in_request(&server, &ada))
        .send()
        .await
        .unwrap();
    expect_error(resp, 429, ErrorCode::TotpLocked).await;
    server.clock.advance(900);
    sign_in(&server, &ada).await;
}

#[tokio::test]
async fn a_code_signs_in_once() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let code = server.totp(&ada);
    assert_eq!(
        sign_in_with_code(&server, &ada, &code).await.status(),
        StatusCode::OK
    );
    let resp = sign_in_with_code(&server, &ada, &code).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    // A fresh code works.
    sign_in(&server, &ada).await;
}

/// Fires `n` sign-ins at once from one address; returns how many got each status.
async fn parallel_sign_ins(server: &TestServer, req: SignInRequest, n: usize) -> (usize, usize) {
    let mut tasks = Vec::new();
    for _ in 0..n {
        let (url, req) = (server.api("/auth/signin"), req.clone());
        tasks.push(tokio::spawn(async move {
            client()
                .post(url)
                .json(&req)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    let (mut checked, mut refused) = (0, 0);
    for task in tasks {
        match task.await.unwrap() {
            401 => checked += 1,
            429 => refused += 1,
            other => panic!("unexpected status {other}"),
        }
    }
    (checked, refused)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_wrong_codes_get_no_more_tries_than_serial_ones() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let mut req = sign_in_request(&server, &ada);
    req.totp = wrong_code(&server, &ada);
    let (checked, refused) = parallel_sign_ins(&server, req.clone(), 40).await;
    assert!(checked <= 4, "{checked} codes checked in parallel");
    assert_eq!(checked + refused, 40);
    // Wrong passwords from the same address, other usernames: same bound.
    let server = TestServer::start().await;
    server.add_user("bob", "password-2").await;
    req.username = "bob".into();
    req.password = "wrong-password".into();
    let (checked, _) = parallel_sign_ins(&server, req, 40).await;
    assert!(checked <= 4, "{checked} passwords checked in parallel");
}

#[tokio::test]
async fn disabled_users_cannot_sign_in_or_refresh() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    server
        .state
        .db()
        .run_blocking(|conn| store::set_disabled(conn, ada.id, true))
        .unwrap();
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&sign_in_request(&server, &ada))
        .send()
        .await
        .unwrap();
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": session.refresh }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    let resp = client()
        .get(server.api("/me/keypair"))
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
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
async fn refresh_rotates_and_reuse_revokes_the_device() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let first = sign_in(&server, &ada).await;
    server.clock.advance(60);
    let resp = refresh(&server, &first.refresh).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let second: RefreshResponse = resp.json().await.unwrap();
    let third: RefreshResponse = refresh(&server, &second.refresh)
        .await
        .json()
        .await
        .unwrap();
    assert_ne!(second.refresh, first.refresh);
    assert_eq!(second.expires_at, server.state.now() + 3600);
    // The new access token works.
    let resp = client()
        .get(server.api("/me/keypair"))
        .bearer_auth(&third.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
    // A token older than the previous one, even within the grace: revoked.
    expect_error(
        refresh(&server, &first.refresh).await,
        401,
        ErrorCode::RefreshReused,
    )
    .await;
    // Every token of a revoked device now says so.
    for token in [&third.refresh, &second.refresh, &first.refresh] {
        expect_error(refresh(&server, token).await, 401, ErrorCode::DeviceRevoked).await;
    }
    let resp = client()
        .get(server.api("/me/keypair"))
        .bearer_auth(&third.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
    expect_error(
        refresh(&server, "made-up").await,
        401,
        ErrorCode::InvalidToken,
    )
    .await;
}

#[tokio::test]
async fn a_lost_refresh_response_can_be_retried_once_within_a_minute() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    // The app sent this refresh but never saw the answer.
    let lost: RefreshResponse = refresh(&server, &session.refresh)
        .await
        .json()
        .await
        .unwrap();
    server.clock.advance(60);
    let resp = refresh(&server, &session.refresh).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let retried: RefreshResponse = resp.json().await.unwrap();
    assert_ne!(retried.refresh, lost.refresh);
    let resp = client()
        .get(server.api("/me/keypair"))
        .bearer_auth(&retried.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
    // The retried pair carries on as normal.
    let next: RefreshResponse = refresh(&server, &retried.refresh)
        .await
        .json()
        .await
        .unwrap();
    // The lost token is retired: showing up later means a copy was kept.
    expect_error(
        refresh(&server, &lost.refresh).await,
        401,
        ErrorCode::RefreshReused,
    )
    .await;
    expect_error(
        refresh(&server, &next.refresh).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;
}

#[tokio::test]
async fn the_previous_token_after_a_minute_or_twice_revokes() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    // After 60 s.
    let session = sign_in(&server, &ada).await;
    let fresh: RefreshResponse = refresh(&server, &session.refresh)
        .await
        .json()
        .await
        .unwrap();
    server.clock.advance(61);
    expect_error(
        refresh(&server, &session.refresh).await,
        401,
        ErrorCode::RefreshReused,
    )
    .await;
    expect_error(
        refresh(&server, &fresh.refresh).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;
    // Twice.
    let session = sign_in(&server, &ada).await;
    refresh(&server, &session.refresh).await;
    assert_eq!(
        refresh(&server, &session.refresh).await.status(),
        StatusCode::OK
    );
    expect_error(
        refresh(&server, &session.refresh).await,
        401,
        ErrorCode::RefreshReused,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_refreshes_leave_one_live_token() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let (a, b) = tokio::join!(
        refresh(&server, &session.refresh),
        refresh(&server, &session.refresh)
    );
    // The second is indistinguishable from a retry, so both answer; only the
    // later pair stays live.
    let a: RefreshResponse = a.json().await.unwrap();
    let b: RefreshResponse = b.json().await.unwrap();
    let device = server
        .state
        .db()
        .run_blocking(|conn| store::get_device(conn, session.device_id))
        .unwrap()
        .unwrap();
    assert!(device.revoked_at.is_none());
    let current = |token: &str| {
        let hash = hash_token(token);
        server
            .state
            .db()
            .run_blocking(|conn| store::device_by_refresh(conn, &hash))
            .unwrap()
            .is_some()
    };
    assert_eq!(
        usize::from(current(&a.refresh)) + usize::from(current(&b.refresh)),
        1
    );
}

#[tokio::test]
async fn idle_devices_must_sign_in_again_unless_the_limit_is_never() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    server.clock.advance(30 * 86_400);
    let resp = refresh(&server, &session.refresh).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "exactly at the limit is fine"
    );
    let fresh: RefreshResponse = resp.json().await.unwrap();
    server.clock.advance(30 * 86_400 + 1);
    expect_error(
        refresh(&server, &fresh.refresh).await,
        401,
        ErrorCode::IdleExpired,
    )
    .await;

    server
        .state
        .db()
        .run_blocking(|conn| {
            store::set_settings(
                conn,
                &store::ServerSettings {
                    idle_limit_days: None,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let session = sign_in(&server, &ada).await;
    assert_eq!(session.settings.idle_limit_days, None);
    server.clock.advance(400 * 86_400);
    assert_eq!(
        refresh(&server, &session.refresh).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn access_tokens_expire_and_sign_out_ends_the_device() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let get = |token: String| {
        let url = server.api("/me/keypair");
        async move { client().get(url).bearer_auth(token).send().await.unwrap() }
    };
    expect_error(get(session.access.clone()).await, 404, ErrorCode::NotFound).await;
    server.clock.advance(3600);
    expect_error(
        get(session.access.clone()).await,
        401,
        ErrorCode::Unauthorized,
    )
    .await;
    let renewed: RefreshResponse = refresh(&server, &session.refresh)
        .await
        .json()
        .await
        .unwrap();
    let resp = client()
        .post(server.api("/auth/signout"))
        .bearer_auth(&renewed.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    expect_error(get(renewed.access).await, 401, ErrorCode::Unauthorized).await;
    // The app can tell the user this device was signed out.
    expect_error(
        refresh(&server, &renewed.refresh).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;
    let resp = client()
        .post(server.api("/auth/signout"))
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
}

#[tokio::test]
async fn invite_lookup_shows_username_and_server_only() {
    let server = TestServer::start_with_config("public_url = \"https://halo.example.com\"").await;
    let now = server.state.now();
    let token = new_token();
    let used = new_token();
    let hashes = (token.hash, used.hash);
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<(), halo_server::StoreError> {
            let user = store::create_user(conn, "newbie", false, now)?;
            store::create_invite(conn, user.id, &hashes.0, now + INVITE_TTL_SECS)?;
            store::create_invite(conn, user.id, &hashes.1, now + INVITE_TTL_SECS)?;
            store::mark_invite_used(conn, &hashes.1, now)?;
            Ok(())
        })
        .unwrap();
    let resp = client()
        .get(server.api(&format!("/invite/{}", token.token)))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let info: InviteInfo = resp.json().await.unwrap();
    assert_eq!(
        info,
        InviteInfo {
            username: "newbie".into(),
            server: "https://halo.example.com".into()
        }
    );
    let resp = client()
        .get(server.api(&format!("/invite/{}", used.token)))
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::InviteInvalid).await;
    server.clock.advance(INVITE_TTL_SECS);
    let resp = client()
        .get(server.api(&format!("/invite/{}", token.token)))
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::InviteInvalid).await;
    // The used link's failure is over an hour old and forgotten: the expired
    // one counts 1, three guesses make 4, which sets a 2 s wait.
    for _ in 0..3 {
        let resp = client()
            .get(server.api("/invite/guess"))
            .send()
            .await
            .unwrap();
        expect_error(resp, 404, ErrorCode::InviteInvalid).await;
    }
    let resp = client()
        .get(server.api("/invite/guess"))
        .send()
        .await
        .unwrap();
    expect_error(resp, 429, ErrorCode::Throttled).await;
}

#[tokio::test]
async fn password_change_needs_current_password_and_code() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let change = |current: &str, new: &str, totp: String| {
        let body = json!({ "current": current, "new": new, "totp": totp });
        let (url, access) = (server.api("/me/password"), session.access.clone());
        async move {
            client()
                .post(url)
                .bearer_auth(access)
                .json(&body)
                .send()
                .await
                .unwrap()
        }
    };
    let resp = change("password-1", "short", server.totp(&ada)).await;
    expect_error(resp, 400, ErrorCode::WeakPassword).await;
    let resp = change("password-x", "password-2", server.totp(&ada)).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    let resp = change("password-1", "password-2", server.totp(&ada)).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let mut old = sign_in_request(&server, &ada);
    old.password = "password-1".into();
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&old)
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    let mut new = ada.clone();
    new.password = "password-2".into();
    sign_in(&server, &new).await;
}

fn key_pair(fill: u8) -> KeyPair {
    KeyPair {
        public_x25519: Blob(vec![fill; 32]),
        public_ed25519: Blob(vec![fill + 1; 32]),
        wrapped_by_passphrase: Blob(vec![fill + 2; 120]),
        wrapped_by_recovery: Blob(vec![fill + 3; 120]),
    }
}

#[tokio::test]
async fn key_pair_is_uploaded_once_and_passphrase_wrap_replaced() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let c = client();
    let url = server.api("/me/keypair");
    let resp = c
        .post(server.api("/me/keypair/passphrase"))
        .bearer_auth(&session.access)
        .json(&json!({ "wrapped_by_passphrase": "AQ" }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
    let mut bad = key_pair(1);
    bad.public_x25519 = Blob(vec![1; 31]);
    let resp = c
        .put(&url)
        .bearer_auth(&session.access)
        .json(&bad)
        .send()
        .await
        .unwrap();
    expect_error(resp, 400, ErrorCode::BadRequest).await;
    let resp = c
        .put(&url)
        .bearer_auth(&session.access)
        .json(&key_pair(1))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let resp = c
        .put(&url)
        .bearer_auth(&session.access)
        .json(&key_pair(9))
        .send()
        .await
        .unwrap();
    expect_error(resp, 409, ErrorCode::Conflict).await;
    let got: KeyPair = c
        .get(&url)
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got, key_pair(1));

    server.clock.advance(10);
    let resp = c
        .post(server.api("/me/keypair/passphrase"))
        .bearer_auth(&session.access)
        .json(&json!({ "wrapped_by_passphrase": Blob(vec![42; 64]) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let got: KeyPair = c
        .get(&url)
        .bearer_auth(&session.access)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got.wrapped_by_passphrase, Blob(vec![42; 64]));
    assert_eq!(got.wrapped_by_recovery, key_pair(1).wrapped_by_recovery);
    let device = server
        .state
        .db()
        .run_blocking(|conn| store::get_device(conn, session.device_id))
        .unwrap()
        .unwrap();
    assert_eq!(device.passphrase_at, Some(server.state.now()));
    let again: SignInResponse = sign_in(&server, &ada).await;
    assert!(again.has_keypair);
}

#[tokio::test]
async fn bodies_over_16_mib_get_413_and_bad_json_400() {
    let server = TestServer::start().await;
    let big = vec![b' '; MAX_BODY_BYTES + 1];
    let resp = client()
        .post(server.api("/auth/signin"))
        .header("content-type", "application/json")
        .body(big)
        .send()
        .await
        .unwrap();
    expect_error(resp, 413, ErrorCode::PayloadTooLarge).await;
    let resp = client()
        .post(server.api("/auth/signin"))
        .header("content-type", "application/json")
        .body("{\"username\": 1}")
        .send()
        .await
        .unwrap();
    expect_error(resp, 400, ErrorCode::BadRequest).await;
}

#[tokio::test]
async fn trusted_proxies_supply_the_client_address() {
    let server = TestServer::start_with_config("trusted_proxies = [\"127.0.0.1\"]").await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = client()
        .post(server.api("/auth/signin"))
        .header("x-forwarded-for", "203.0.113.5")
        .json(&sign_in_request(&server, &ada))
        .send()
        .await
        .unwrap();
    let session: SignInResponse = resp.json().await.unwrap();
    let device = server
        .state
        .db()
        .run_blocking(|conn| store::get_device(conn, session.device_id))
        .unwrap()
        .unwrap();
    assert_eq!(device.last_ip.as_deref(), Some("203.0.113.5"));
}

#[tokio::test]
async fn a_device_renames_itself() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let session = sign_in(&server, &ada).await;
    let name = |server: &TestServer, id| {
        server
            .state
            .db()
            .run_blocking(move |conn| store::get_device(conn, id))
            .unwrap()
            .unwrap()
            .name
    };
    let resp = client()
        .patch(server.api("/me/device"))
        .bearer_auth(&session.access)
        .json(&json!({ "name": "  Desk Mac  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(name(&server, session.device_id), "Desk Mac");
    let long = "x".repeat(150);
    client()
        .patch(server.api("/me/device"))
        .bearer_auth(&session.access)
        .json(&json!({ "name": long }))
        .send()
        .await
        .unwrap();
    assert_eq!(name(&server, session.device_id).chars().count(), 100);
    client()
        .patch(server.api("/me/device"))
        .bearer_auth(&session.access)
        .json(&json!({ "name": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(name(&server, session.device_id), "Unnamed device");
    let resp = client()
        .patch(server.api("/me/device"))
        .json(&json!({ "name": "x" }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
}

//! The directory re-check when a directory user's device refreshes
//! (spec §4.1), against `halo-ldap-testserver`.

mod common;

use common::shared::{next_event, open_stream};
use common::{client, expect_error};
use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server::store;
use halo_server::testing::TestServer;
use halo_server_api::{
    DeviceInfo, ErrorCode, RefreshResponse, SignInRequest, SignInResponse, SignOutReason,
    StreamEvent,
};
use halo_server_ldap::{LdapSettings, Preset};
use reqwest::StatusCode;

struct Env {
    server: TestServer,
    ldap: LdapTestServer,
    dir: TestDir,
}

async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = false;
    tweak(&mut s, &dir);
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

async fn sign_in(server: &TestServer, username: &str, password: &str) -> SignInResponse {
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&SignInRequest {
            username: username.into(),
            password: password.into(),
            totp: String::new(),
            device: DeviceInfo {
                name: "Test Mac".into(),
                platform: "macOS".into(),
            },
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

async fn refresh(server: &TestServer, token: &str) -> reqwest::Response {
    client()
        .post(server.api("/auth/refresh"))
        .json(&serde_json::json!({ "refresh": token }))
        .send()
        .await
        .unwrap()
}

async fn refreshed(server: &TestServer, token: &str) -> RefreshResponse {
    let resp = refresh(server, token).await;
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

async fn user_named(server: &TestServer, name: &str) -> store::User {
    let name = name.to_string();
    server
        .state
        .db()
        .run(move |conn| store::find_user_by_name(conn, &name))
        .await
        .unwrap()
        .unwrap()
}

/// Past the re-check interval (the access token lifetime, 3600 s).
const STALE: i64 = 3601;

async fn checked_at(server: &TestServer, name: &str) -> Option<i64> {
    let id = user_named(server, name).await.id;
    server
        .state
        .db()
        .run(move |conn| store::directory_link(conn, id))
        .await
        .unwrap()
        .unwrap()
        .checked_at
}

#[tokio::test]
async fn a_fresh_check_makes_no_directory_call_and_a_stale_one_does() {
    // The service connection is pooled, so the bind count can't tell; the
    // directory being down does: a fresh check refreshes without it.
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let signed_in_at = checked_at(&e.server, "dana").await.unwrap();
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE - 600);
    let next = refreshed(&e.server, &session.refresh).await;
    assert_eq!(checked_at(&e.server, "dana").await, Some(signed_in_at));
    // Stale: the check runs (and here finds the directory down).
    e.server.clock.advance(600);
    let resp = refresh(&e.server, &next.refresh).await;
    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
    e.ldap.set_unreachable(false);
    let next = refreshed(&e.server, &next.refresh).await;
    let now = e.server.state.now();
    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
    // The check restarted the interval.
    e.ldap.set_unreachable(true);
    e.server.clock.advance(STALE - 600);
    refreshed(&e.server, &next.refresh).await;
}

/// The audit events named `event`, oldest first, as (actor kind, target id).
async fn audit_named(
    server: &TestServer,
    event: &'static str,
) -> Vec<(String, Option<uuid::Uuid>)> {
    server
        .state
        .db()
        .run(move |conn| store::audit::rows_after(conn, 0, 10_000))
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.event == event)
        .map(|r| (r.actor_kind, r.target_id))
        .collect()
}

#[tokio::test]
async fn disabled_in_the_directory_refuses_the_refresh_and_signs_streams_out() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let mut stream = open_stream(&e.server, &session).await;
    e.dir.set_disabled("dana", true);
    e.server.clock.advance(STALE);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Disabled
        })
    );
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.disabled);
    assert_eq!(dana.disabled_by, Some(store::DisabledBy::Directory));
    assert_eq!(dana.directory_state, Some(store::DirectoryState::Disabled));
    assert_eq!(
        audit_named(&e.server, "user.disabled_by_directory").await,
        [("directory".to_string(), Some(dana.id))]
    );
    // The device is gone for good.
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
}

#[tokio::test]
async fn gone_from_the_directory_is_disabled_and_marked_gone() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.dir.delete_user("dana");
    e.server.clock.advance(STALE);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.disabled);
    assert_eq!(dana.directory_state, Some(store::DirectoryState::Gone));
    assert_eq!(
        audit_named(&e.server, "user.gone_from_directory").await,
        [("directory".to_string(), Some(dana.id))]
    );
}

#[tokio::test]
async fn leaving_the_required_group_is_disabled() {
    let e = env(|s, d| {
        s.required_group = Some(format!("cn=halo-ops,ou=groups,{}", d.base_dn()));
    })
    .await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let dn = e.dir.user("dana").unwrap().dn;
    e.dir.remove_member("halo-ops", &dn);
    e.server.clock.advance(STALE);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    assert!(user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn re_enabled_in_the_directory_works_after_a_new_sign_in() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.dir.set_disabled("dana", true);
    e.server.clock.advance(STALE);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    e.dir.set_disabled("dana", false);
    let again = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    assert!(!user_named(&e.server, "dana").await.disabled);
    let dana = user_named(&e.server, "dana").await;
    assert_eq!(
        audit_named(&e.server, "user.enabled_by_directory").await,
        [("directory".to_string(), Some(dana.id))]
    );
    e.server.clock.advance(STALE);
    refreshed(&e.server, &again.refresh).await;
}

#[tokio::test]
async fn a_directory_that_is_down_is_a_503_and_the_same_token_works_later() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.server.clock.advance(STALE);
    let before = checked_at(&e.server, "dana").await;
    e.ldap.set_unreachable(true);
    for _ in 0..2 {
        let resp = refresh(&e.server, &session.refresh).await;
        let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
        assert_eq!(err.retry_after, Some(60));
    }
    assert_eq!(checked_at(&e.server, "dana").await, before);
    e.ldap.set_unreachable(false);
    refreshed(&e.server, &session.refresh).await;
    assert!(!user_named(&e.server, "dana").await.disabled);
}

#[tokio::test]
async fn a_directory_that_is_down_does_not_touch_fresh_checks_or_local_users() {
    let e = env(|_, _| {}).await;
    let local = e.server.add_user("ada", "password-1").await;
    let local = common::sign_in(&e.server, &local).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.ldap.set_unreachable(true);
    refreshed(&e.server, &session.refresh).await;
    e.server.clock.advance(STALE);
    refreshed(&e.server, &local.refresh).await;
}

#[tokio::test]
async fn with_the_directory_off_a_directory_device_is_revoked() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let mut stream = open_stream(&e.server, &session).await;
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = false;
    save(&e.server, &s).await;
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 401, ErrorCode::DirectoryDisabled).await;
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
}

#[tokio::test]
async fn the_previous_token_still_follows_the_grace_rules_after_a_check() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.server.clock.advance(STALE);
    let first = refreshed(&e.server, &session.refresh).await;
    // The response was lost: the previous token works once more...
    let retry = refreshed(&e.server, &session.refresh).await;
    assert_ne!(retry.refresh, first.refresh);
    // ...and then it counts as reuse.
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 401, ErrorCode::RefreshReused).await;
}

async fn set_checked_at(server: &TestServer, name: &str, at: i64) {
    let id = user_named(server, name).await.id;
    server
        .state
        .db()
        .run(move |conn| -> Result<_, halo_server::StoreError> {
            conn.execute(
                "UPDATE users SET directory_checked_at = ?2 WHERE id = ?1",
                rusqlite::params![id, at],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn enabled_but_unusable_settings_are_an_outage_not_a_switch_off() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![e.ldap.url()];
    s.allow_unencrypted = true;
    s.custom_ca_pem = Some("this is not a certificate".into());
    save(&e.server, &s).await;
    assert!(
        e.server.state.directory().is_none(),
        "handle failed to build"
    );
    let resp = refresh(&e.server, &session.refresh).await;
    let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
    assert_eq!(err.retry_after, Some(60));
    // The device survived.
    s.enabled = false;
    save(&e.server, &s).await;
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 401, ErrorCode::DirectoryDisabled).await;
}

#[tokio::test]
async fn a_check_stamped_in_the_future_is_stale() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let now = e.server.state.now();
    set_checked_at(&e.server, "dana", now + 100_000).await;
    e.ldap.set_unreachable(true);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
    e.ldap.set_unreachable(false);
    refreshed(&e.server, &session.refresh).await;
    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
}

#[tokio::test]
async fn the_last_enabled_admin_is_kept_when_the_directory_disables_them() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let id = session.user_id;
    e.server
        .state
        .db()
        .run(move |conn| store::set_admin(conn, id, true))
        .await
        .unwrap();
    e.dir.set_disabled("dana", true);
    e.server.clock.advance(STALE);
    refreshed(&e.server, &session.refresh).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(!dana.disabled && dana.is_admin);
    assert_eq!(dana.directory_state, Some(store::DirectoryState::Disabled));
}

#[tokio::test]
async fn without_an_admin_group_the_admin_flag_is_left_alone() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    let id = session.user_id;
    e.server
        .state
        .db()
        .run(move |conn| store::set_admin(conn, id, true))
        .await
        .unwrap();
    e.server.clock.advance(STALE);
    refreshed(&e.server, &session.refresh).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.is_admin && !dana.admin_from_directory);
}

#[tokio::test]
async fn the_admin_group_sets_and_clears_the_flag_on_refresh() {
    let e = env(|s, d| {
        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
    })
    .await;
    // Another enabled admin, so the directory may demote dana.
    e.server.add_admin("root", "password-1").await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    assert!(!user_named(&e.server, "dana").await.is_admin);
    let dn = e.dir.user("dana").unwrap().dn;
    e.dir.add_member("halo-admins", &dn);
    e.server.clock.advance(STALE);
    let next = refreshed(&e.server, &session.refresh).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(dana.is_admin && dana.admin_from_directory);
    e.dir.remove_member("halo-admins", &dn);
    e.server.clock.advance(STALE);
    refreshed(&e.server, &next.refresh).await;
    let dana = user_named(&e.server, "dana").await;
    assert!(!dana.is_admin && !dana.admin_from_directory);
}

#[tokio::test]
async fn a_stale_check_is_also_reached_through_the_previous_token() {
    let e = env(|_, _| {}).await;
    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
    e.server.clock.advance(STALE);
    let first = refreshed(&e.server, &session.refresh).await;
    // Make the check stale again without moving the clock, then retry the
    // previous token (inside its grace) while the directory is down.
    let now = e.server.state.now();
    set_checked_at(&e.server, "dana", now - STALE).await;
    e.ldap.set_unreachable(true);
    let resp = refresh(&e.server, &session.refresh).await;
    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
    e.ldap.set_unreachable(false);
    let retry = refreshed(&e.server, &session.refresh).await;
    assert_ne!(retry.refresh, first.refresh);
    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
}

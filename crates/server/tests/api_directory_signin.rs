//! Directory sign-in (`/auth/signin`, `/auth/signin/enrol`, `/me/password`
//! and the web admin's sign-in) against `halo-ldap-testserver`.

mod common;

use common::browser::Browser;
use common::{client, expect_error};
use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server::store;
use halo_server::testing::TestServer;
use halo_server_api::{
    AccountSource, ApiError, DeviceInfo, EnrolTotpRequest, ErrorCode, RefreshRequest,
    RefreshResponse, SignInRequest, SignInResponse,
};
use halo_server_auth::{totp_at, TotpSecret};
use halo_server_ldap::{LdapSettings, Preset, Provisioning};
use reqwest::StatusCode;

struct Env {
    server: TestServer,
    ldap: LdapTestServer,
    dir: TestDir,
}

fn settings(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
    let preset = match profile {
        Profile::ActiveDirectory => Preset::ActiveDirectory,
        Profile::Generic => Preset::Generic,
    };
    let mut s = LdapSettings::preset_defaults(preset);
    s.enabled = true;
    s.urls = vec![url.to_string()];
    s.allow_unencrypted = true;
    s.bind_dn = td.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", td.base_dn());
    s.group_base = format!("ou=groups,{}", td.base_dn());
    s.require_totp = false;
    s
}

fn group_dn(td: &TestDir, name: &str) -> String {
    format!("cn={name},ou=groups,{}", td.base_dn())
}

async fn env_with(profile: Profile, tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(profile);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let mut s = settings(profile, &dir, &ldap.url());
    tweak(&mut s, &dir);
    save(&server, &s).await;
    Env { server, ldap, dir }
}

async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
    env_with(Profile::ActiveDirectory, tweak).await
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

async fn post_signin(server: &TestServer, req: &SignInRequest) -> reqwest::Response {
    client()
        .post(server.api("/auth/signin"))
        .json(req)
        .send()
        .await
        .unwrap()
}

async fn signed_in(server: &TestServer, username: &str, password: &str) -> SignInResponse {
    let resp = post_signin(server, &request(username, password, "")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

fn code(server: &TestServer, secret_base32: &str) -> String {
    let secret = TotpSecret::from_base32(secret_base32).unwrap();
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), server.state.now() as u64)
    )
}

fn wrong(code: &str) -> String {
    format!("{:06}", (code.parse::<u32>().unwrap() + 3) % 1_000_000)
}

/// Starts an enrolment for `username` and returns `(token, secret_base32)`.
async fn start_enrolment(server: &TestServer, username: &str) -> (String, String) {
    let resp = post_signin(server, &request(username, SEED_PASSWORD, "")).await;
    let err = expect_error(resp, 401, ErrorCode::TotpEnrolmentRequired).await;
    let info = err.enrolment.expect("enrolment info");
    assert!(info.otpauth_uri.starts_with("otpauth://totp/Halo:"));
    assert!(info.otpauth_uri.contains(&info.secret_base32));
    (info.token, info.secret_base32)
}

async fn enrol(server: &TestServer, token: &str, totp: &str) -> reqwest::Response {
    client()
        .post(server.api("/auth/signin/enrol"))
        .json(&EnrolTotpRequest {
            enrolment_token: token.into(),
            totp: totp.into(),
            device: DeviceInfo {
                name: "Test Mac".into(),
                platform: "macOS".into(),
            },
        })
        .send()
        .await
        .unwrap()
}

async fn user_named(server: &TestServer, name: &str) -> Option<store::User> {
    let name = name.to_string();
    server
        .state
        .db()
        .run(move |conn| store::find_user_by_name(conn, &name))
        .await
        .unwrap()
}

#[tokio::test]
async fn automatic_provisioning_creates_the_user_and_ignores_totp_when_off() {
    let e = env(|_, _| {}).await;
    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
    assert_eq!(session.source, AccountSource::Ldap);
    assert!(!session.has_keypair);
    let user = user_named(&e.server, "dana").await.unwrap();
    assert_eq!(user.id, session.user_id);
    assert_eq!(user.source, AccountSource::Ldap);
    assert!(!user.has_password && !user.has_totp && !user.is_admin);
    // The group cache was written; the directory's case is normalised.
    let id = user.id;
    let groups = e
        .server
        .state
        .db()
        .run(move |conn| store::user_groups(conn, id))
        .await
        .unwrap();
    assert!(groups.contains(&halo_server_ldap::normalize_dn(&group_dn(
        &e.dir,
        "halo-users"
    ))));
    // A second sign-in finds the same user.
    let again = signed_in(&e.server, "dana", SEED_PASSWORD).await;
    assert_eq!(again.user_id, session.user_id);
    // A directory code is ignored with Require TOTP off.
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "123456")).await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn generic_profile_signs_in_too() {
    let e = env_with(Profile::Generic, |_, _| {}).await;
    let session = signed_in(&e.server, "eli", SEED_PASSWORD).await;
    assert_eq!(session.source, AccountSource::Ldap);
}

#[tokio::test]
async fn admin_added_provisioning_refuses_unknown_users() {
    let e = env(|s, _| s.provisioning = Provisioning::AdminAdded).await;
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert!(user_named(&e.server, "dana").await.is_none());
}

#[tokio::test]
async fn the_required_group_gates_creation_and_the_admin_group_sets_admin() {
    let e = env(|s, d| {
        s.required_group = Some(group_dn(d, "halo-ops"));
        s.admin_group = Some(group_dn(d, "halo-admins"));
    })
    .await;
    // `fay` is in halo-admins but not halo-ops: refused, nothing created.
    let resp = post_signin(&e.server, &request("fay", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert!(user_named(&e.server, "fay").await.is_none());
    // `dana` (in halo-ops) is in; not an admin.
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
    let dana = user_named(&e.server, "dana").await.unwrap();
    assert!(!dana.is_admin);
    // `eli` is in halo-ops through the nested group (AD matches the chain).
    signed_in(&e.server, "eli", SEED_PASSWORD).await;
    // Once `fay` is in the required group too, they are made an admin.
    let fay_dn = e.dir.user("fay").unwrap().dn;
    e.dir.add_member("halo-ops", &fay_dn);
    signed_in(&e.server, "fay", SEED_PASSWORD).await;
    let fay = user_named(&e.server, "fay").await.unwrap();
    assert!(fay.is_admin && fay.admin_from_directory);
}

#[tokio::test]
async fn a_local_name_wins_and_the_directory_is_not_asked() {
    let e = env(|_, _| {}).await;
    let local = e.server.add_user("dana", "password-1").await;
    let before = e.dir.bind_count();
    // The directory password is wrong for the local account.
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert_eq!(e.dir.bind_count(), before, "no directory bind");
    // The local account signs in as before, and is local.
    let session = common::sign_in(&e.server, &local).await;
    assert_eq!(session.source, AccountSource::Local);
    let dana = user_named(&e.server, "dana").await.unwrap();
    assert_eq!(dana.source, AccountSource::Local);
}

#[tokio::test]
async fn a_directory_user_whose_name_is_taken_is_refused() {
    // The directory renames dana and creates a different entry named dana
    // (another id). Halo still has "dana" for the old entry until it is
    // checked, so the new entry can't take the name.
    let e = env(|_, _| {}).await;
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
    e.dir.rename("dana", "dana-old");
    e.dir.add_user("dana", SEED_PASSWORD);
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
}

#[tokio::test]
async fn a_rename_in_the_directory_is_followed() {
    let e = env(|_, _| {}).await;
    let first = signed_in(&e.server, "dana", SEED_PASSWORD).await;
    e.dir.rename("dana", "dana2");
    let second = signed_in(&e.server, "dana2", SEED_PASSWORD).await;
    assert_eq!(second.user_id, first.user_id);
    assert!(user_named(&e.server, "dana").await.is_none());
    assert_eq!(
        user_named(&e.server, "dana2").await.unwrap().id,
        first.user_id
    );
}

#[tokio::test]
async fn an_empty_password_is_refused_without_a_bind() {
    let e = env(|_, _| {}).await;
    let before = e.dir.bind_count();
    let resp = post_signin(&e.server, &request("dana", "", "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert_eq!(e.dir.bind_count(), before);
}

#[tokio::test]
async fn wrong_directory_passwords_back_off_like_local_ones() {
    let e = env(|_, _| {}).await;
    for _ in 0..4 {
        let resp = post_signin(&e.server, &request("dana", "wrong-password", "")).await;
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    let before = e.dir.bind_count();
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    assert_eq!(resp.headers()["retry-after"], "2");
    expect_error(resp, 429, ErrorCode::Throttled).await;
    assert_eq!(e.dir.bind_count(), before, "throttled before any bind");
    e.server.clock.advance(2);
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
}

#[tokio::test]
async fn an_ad_disabled_user_is_refused_by_the_bind_itself() {
    let e = env(|_, _| {}).await;
    e.dir.set_disabled("dana", true);
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
}

#[tokio::test]
async fn a_disabled_filter_that_does_not_block_binds_reports_user_disabled() {
    // Generic profile: the "disabled" filter matches eli by an attribute that
    // doesn't stop the bind, so the check itself finds the account disabled.
    let e = env_with(Profile::Generic, |s, _| {
        s.disabled_filter = "(uid=eli)".into()
    })
    .await;
    let resp = post_signin(&e.server, &request("eli", SEED_PASSWORD, "")).await;
    expect_error(resp, 403, ErrorCode::UserDisabled).await;
    let eli = user_named(&e.server, "eli").await.unwrap();
    assert!(eli.disabled);
    assert_eq!(eli.disabled_by, Some(store::DisabledBy::Directory));
    // Others are unaffected.
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
}

#[tokio::test]
async fn totp_on_enrols_in_the_app_then_asks_for_codes() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let session: SignInResponse = resp.json().await.unwrap();
    assert_eq!(session.source, AccountSource::Ldap);
    let dana = user_named(&e.server, "dana").await.unwrap();
    assert!(dana.has_totp);

    // The enrolment code is used up: a sign-in in the same step needs the next.
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    let err: ApiError = {
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        resp.json().await.unwrap()
    };
    assert_eq!(err.code, ErrorCode::TotpRequired);
    assert!(err.enrolment.is_none());
    let resp = post_signin(
        &e.server,
        &request("dana", SEED_PASSWORD, &code(&e.server, &secret)),
    )
    .await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    e.server.clock.advance(30);
    let good = code(&e.server, &secret);
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, &wrong(&good))).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    e.server.clock.advance(2);
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, &good)).await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_empty_code_is_not_a_failure() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    enrol(&e.server, &token, &code(&e.server, &secret)).await;
    for _ in 0..8 {
        let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
        expect_error(resp, 401, ErrorCode::TotpRequired).await;
    }
    e.server.clock.advance(30);
    let resp = post_signin(
        &e.server,
        &request("dana", SEED_PASSWORD, &code(&e.server, &secret)),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "never throttled or locked");
}

#[tokio::test]
async fn local_users_get_totp_required_for_an_empty_code() {
    let e = env(|_, _| {}).await;
    let ada = e.server.add_user("ada", "password-1").await;
    let resp = post_signin(&e.server, &request("ada", "password-1", "")).await;
    expect_error(resp, 401, ErrorCode::TotpRequired).await;
    let resp = post_signin(&e.server, &request("ada", "wrong-password", "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    let session = common::sign_in(&e.server, &ada).await;
    assert_eq!(session.source, AccountSource::Local);
}

#[tokio::test]
async fn enrolment_tokens_are_single_use_and_expire() {
    let e = env(|s, _| s.require_totp = true).await;
    // A used one can't be replayed after success.
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let c = code(&e.server, &secret);
    assert_eq!(enrol(&e.server, &token, &c).await.status(), StatusCode::OK);
    let resp = enrol(&e.server, &token, &c).await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    // Expiry after 10 minutes.
    let (token, secret) = start_enrolment(&e.server, "eli").await;
    e.server.clock.advance(601);
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    let resp = enrol(&e.server, "not-a-token", "123456").await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
}

#[tokio::test]
async fn a_wrong_code_leaves_the_enrolment_so_the_right_one_still_works() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(user_named(&e.server, "dana").await.unwrap().has_totp);
}

#[tokio::test]
async fn five_wrong_codes_spend_the_enrolment() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    for _ in 0..5 {
        // Past the address throttle's backoff between tries.
        e.server.clock.advance(20);
        let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    e.server.clock.advance(20);
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
}

#[tokio::test]
async fn wrong_codes_count_against_the_address_throttle() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, _) = start_enrolment(&e.server, "dana").await;
    for _ in 0..4 {
        let resp = enrol(&e.server, &token, "000000").await;
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    let resp = enrol(&e.server, &token, "000000").await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn two_concurrent_right_codes_register_exactly_one_device() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let c = code(&e.server, &secret);
    let (a, b) = tokio::join!(enrol(&e.server, &token, &c), enrol(&e.server, &token, &c));
    let mut statuses = [a.status().as_u16(), b.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 401]);
    let devices = halo_server::admin::list_devices(&e.server.state)
        .await
        .unwrap()
        .iter()
        .filter(|d| d.username == "dana" && d.device.revoked_at.is_none())
        .count();
    assert_eq!(devices, 1);
}

#[tokio::test]
async fn enrolment_never_overwrites_a_secret_set_meanwhile() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let id = user_named(&e.server, "dana").await.unwrap().id;
    e.server
        .state
        .db()
        .run(move |conn| store::set_totp_secret(conn, id, &[9; 20], None))
        .await
        .unwrap();
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    let stored = e
        .server
        .state
        .db()
        .run(move |conn| store::user_secrets(conn, id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.totp_secret, Some(vec![9; 20]));
}

#[tokio::test]
async fn enrolment_needs_the_directory_to_be_on() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let mut off = settings(Profile::ActiveDirectory, &e.dir, &e.ldap.url());
    off.enabled = false;
    save(&e.server, &off).await;
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
}

#[tokio::test]
async fn enrolment_attempts_are_throttled_by_address() {
    let e = env(|s, _| s.require_totp = true).await;
    for _ in 0..4 {
        let resp = enrol(&e.server, "bad-token", "000000").await;
        expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
    }
    // Unknown tokens aren't counted, but wrong codes are: spend four.
    for _ in 0..4 {
        let (token, _) = start_enrolment(&e.server, "dana").await;
        let resp = enrol(&e.server, &token, "000000").await;
        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    }
    let resp = client()
        .post(e.server.api("/auth/signin/enrol"))
        .json(&serde_json::json!({
            "enrolment_token": "x", "totp": "000000",
            "device": {"name": "n", "platform": "p"}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn an_unreachable_directory_is_503_and_no_failure() {
    let e = env(|_, _| {}).await;
    e.ldap.set_unreachable(true);
    for _ in 0..6 {
        let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
        let retry = resp.headers()["retry-after"].to_str().unwrap().to_string();
        let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
        assert_eq!(err.retry_after, Some(60));
        assert_eq!(retry, "60");
    }
    e.ldap.set_unreachable(false);
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
}

#[tokio::test]
async fn directory_users_cannot_change_their_password() {
    let e = env(|_, _| {}).await;
    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
    let resp = client()
        .post(e.server.api("/me/password"))
        .bearer_auth(&session.access)
        .json(&serde_json::json!({
            "current": SEED_PASSWORD, "new": "a-new-password-1", "totp": ""
        }))
        .send()
        .await
        .unwrap();
    expect_error(resp, 409, ErrorCode::PasswordManagedByDirectory).await;
}

#[tokio::test]
async fn refresh_responses_carry_the_source() {
    let e = env(|_, _| {}).await;
    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
    let resp = client()
        .post(e.server.api("/auth/refresh"))
        .json(&RefreshRequest {
            refresh: session.refresh,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let refreshed: RefreshResponse = resp.json().await.unwrap();
    assert_eq!(refreshed.source, AccountSource::Ldap);
    let ada = e.server.add_user("ada", "password-1").await;
    let local = common::sign_in(&e.server, &ada).await;
    let resp = client()
        .post(e.server.api("/auth/refresh"))
        .json(&RefreshRequest {
            refresh: local.refresh,
        })
        .send()
        .await
        .unwrap();
    let refreshed: RefreshResponse = resp.json().await.unwrap();
    assert_eq!(refreshed.source, AccountSource::Local);
}

#[tokio::test]
async fn an_ldap_user_cannot_sign_in_while_the_source_is_off() {
    let e = env(|_, _| {}).await;
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
    let mut off = settings(Profile::ActiveDirectory, &e.dir, &e.ldap.url());
    off.enabled = false;
    save(&e.server, &off).await;
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
}

#[tokio::test]
async fn directory_sign_in_works_over_starttls() {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ca = TestCa::new();
    let ldap = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = settings(Profile::ActiveDirectory, &dir, &ldap.url());
    s.allow_unencrypted = false;
    s.custom_ca_pem = Some(ca.cert_pem());
    save(&server, &s).await;
    let session = signed_in(&server, "dana", SEED_PASSWORD).await;
    assert_eq!(session.source, AccountSource::Ldap);
    assert!(ldap.starttls_used());
}

// ---- web admin ----

fn key_from(page: &common::browser::Page) -> String {
    let at = page.body.find("Key: <code>").expect("key on the page") + "Key: <code>".len();
    let end = at + page.body[at..].find("</code>").unwrap();
    page.body[at..end].replace(' ', "")
}

async fn web_signin_form(browser: &mut Browser) -> String {
    browser.get("/admin/signin").await.field("csrf")
}

#[tokio::test]
async fn a_directory_admin_enrols_on_the_web_page_and_signs_in() {
    // Require TOTP is off for the app; the web admin needs a code anyway.
    let e = env(|s, d| s.admin_group = Some(group_dn(d, "halo-admins"))).await;
    let mut browser = Browser::new(&e.server);
    let csrf = web_signin_form(&mut browser).await;
    let page = browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "fay"),
                ("password", SEED_PASSWORD),
                ("code", ""),
            ],
        )
        .await;
    page.assert_status(200)
        .assert_contains("Set up your authenticator")
        .assert_contains("action=\"/admin/signin/enrol\"")
        .assert_contains("<svg");
    let token = page.field("token");
    let secret = key_from(&page);

    // A wrong code shows the same page and key again; the token is still good.
    let bad = browser
        .post(
            "/admin/signin/enrol",
            &[
                ("csrf", &csrf),
                ("token", &token),
                ("code", &wrong(&code(&e.server, &secret))),
            ],
        )
        .await;
    bad.assert_status(401)
        .assert_contains("That code didn&#39;t work. Try again.")
        .assert_contains("action=\"/admin/signin/enrol\"")
        .assert_contains("<svg");
    assert_eq!(bad.field("token"), token);
    assert_eq!(key_from(&bad), secret);

    // The CSRF token is enforced.
    let refused = browser
        .post(
            "/admin/signin/enrol",
            &[
                ("csrf", "nope"),
                ("token", &token),
                ("code", &code(&e.server, &secret)),
            ],
        )
        .await;
    refused.assert_status(403);
    let done = browser
        .post(
            "/admin/signin/enrol",
            &[
                ("csrf", &csrf),
                ("token", &token),
                ("code", &code(&e.server, &secret)),
            ],
        )
        .await;
    done.assert_status(303);
    assert_eq!(done.location(), "/admin");
    assert!(browser.cookies.contains_key("halo_admin"));

    // Next time: the password and the next code; an empty one is asked for.
    let mut again = Browser::new(&e.server);
    let csrf = web_signin_form(&mut again).await;
    let page = again
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "fay"),
                ("password", SEED_PASSWORD),
                ("code", ""),
            ],
        )
        .await;
    page.assert_status(401)
        .assert_contains("Enter the code from your authenticator");
    e.server.clock.advance(30);
    let page = again
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "fay"),
                ("password", SEED_PASSWORD),
                ("code", &code(&e.server, &secret)),
            ],
        )
        .await;
    page.assert_status(303);
}

#[tokio::test]
async fn a_directory_user_who_is_not_an_admin_cannot_use_the_web_admin() {
    let e = env(|s, d| s.admin_group = Some(group_dn(d, "halo-admins"))).await;
    let mut browser = Browser::new(&e.server);
    let csrf = web_signin_form(&mut browser).await;
    let page = browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "dana"),
                ("password", SEED_PASSWORD),
                ("code", ""),
            ],
        )
        .await;
    page.assert_status(200);
    let (token, secret) = (page.field("token"), key_from(&page));
    let done = browser
        .post(
            "/admin/signin/enrol",
            &[
                ("csrf", &csrf),
                ("token", &token),
                ("code", &code(&e.server, &secret)),
            ],
        )
        .await;
    done.assert_status(403).assert_contains("not an admin");
    assert!(!browser.cookies.contains_key("halo_admin"));
    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
}

#[tokio::test]
async fn the_web_admin_reports_an_unreachable_directory() {
    let e = env(|_, _| {}).await;
    e.ldap.set_unreachable(true);
    let mut browser = Browser::new(&e.server);
    let csrf = web_signin_form(&mut browser).await;
    let page = browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "fay"),
                ("password", SEED_PASSWORD),
                ("code", "123456"),
            ],
        )
        .await;
    page.assert_status(503)
        .assert_contains("reach the directory");
}

/// The audit rows named `event`, oldest first.
async fn audit_rows(server: &TestServer, event: &'static str) -> Vec<store::audit::AuditRow> {
    server
        .state
        .db()
        .run(move |conn| store::audit::rows_after(conn, 0, 10_000))
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.event == event)
        .collect()
}

fn reason(row: &store::audit::AuditRow) -> String {
    let details: serde_json::Value = serde_json::from_str(&row.details).unwrap();
    details["reason"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_wrong_directory_password_is_audited_as_password() {
    let e = env(|_, _| {}).await;
    // No Halo account yet: the typed name, no id.
    let resp = post_signin(&e.server, &request("dana", "wrong-password", "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    e.server.clock.advance(60);
    signed_in(&e.server, "dana", SEED_PASSWORD).await;
    e.server.clock.advance(60);
    let resp = post_signin(&e.server, &request("dana", "wrong-password", "")).await;
    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
    let dana = user_named(&e.server, "dana").await.unwrap();
    let failed = audit_rows(&e.server, "signin.failed").await;
    assert_eq!(failed.len(), 2);
    assert_eq!(
        (
            reason(&failed[0]),
            failed[0].actor_id,
            failed[0].actor_name.as_deref()
        ),
        ("password".to_string(), None, Some("dana"))
    );
    assert_eq!(
        (reason(&failed[1]), failed[1].actor_id),
        ("password".to_string(), Some(dana.id))
    );
}

#[tokio::test]
async fn an_unreachable_directory_is_audited_as_directory() {
    let e = env(|_, _| {}).await;
    e.ldap.set_unreachable(true);
    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
    let failed = audit_rows(&e.server, "signin.failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(reason(&failed[0]), "directory");
    assert_eq!(failed[0].actor_name.as_deref(), Some("dana"));
    assert_eq!(failed[0].ip.as_deref(), Some("127.0.0.1"));
}

#[tokio::test]
async fn enrolling_an_authenticator_is_audited() {
    let e = env(|s, _| s.require_totp = true).await;
    let (token, secret) = start_enrolment(&e.server, "dana").await;
    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let dana = user_named(&e.server, "dana").await.unwrap();
    let rows = audit_rows(&e.server, "totp.enrolled").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].actor_id, Some(dana.id));
    assert_eq!(rows[0].target_id, Some(dana.id));
    assert_eq!(rows[0].ip.as_deref(), Some("127.0.0.1"));
    assert!(!rows[0].details.contains(&secret));
    assert_eq!(audit_rows(&e.server, "signin.ok").await.len(), 1);
}

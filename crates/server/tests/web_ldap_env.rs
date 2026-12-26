//! The Directory page with `HALO_LDAP_BIND_PASSWORD` set. Its own test
//! binary: the variable is process-wide.

mod common;

use common::browser::Browser;
use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
use halo_server::testing::TestServer;

#[tokio::test]
async fn the_environment_password_goes_only_to_an_unchanged_target() {
    std::env::set_var("HALO_LDAP_BIND_PASSWORD", SERVICE_PASSWORD);
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let other = LdapTestServer::start(TestDir::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let fields = |url, password| common::ldap::settings(&dir, &csrf, url, true, password);

    // No stored settings yet: the target counts as changed, so a typed
    // password equal to the environment's is needed.
    let page = browser
        .post_owned("/admin/ldap/test", &fields(ldap.url(), None))
        .await;
    page.assert_status(400)
        .assert_contains("Re-enter the service account password");
    let page = browser
        .post_owned("/admin/ldap", &fields(ldap.url(), Some(SERVICE_PASSWORD)))
        .await;
    assert_eq!(page.status, 303, "{}", page.body);
    let stored = server
        .state
        .db()
        .run(|conn| halo_server::store::get_ldap_settings(conn))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.bind_password, "",
        "the environment password is never stored"
    );

    // Unchanged target: the environment password is used, nothing typed.
    let page = browser
        .post_owned("/admin/ldap/test", &fields(ldap.url(), None))
        .await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
    assert!(browser
        .get("/admin/ldap")
        .await
        .body
        .contains("Set by HALO_LDAP_BIND_PASSWORD</p>"));

    // Changed target with a wrong typed password: refused, no bind there.
    let page = browser
        .post_owned("/admin/ldap/test", &fields(other.url(), Some("wrong")))
        .await;
    page.assert_status(400)
        .assert_contains("Re-enter the service account password");
    let page = browser
        .post_owned("/admin/ldap", &fields(other.url(), Some("wrong")))
        .await;
    page.assert_status(422);
    assert_eq!(other.directory().bind_count(), 0);

    // Changed target with the right typed password works.
    let page = browser
        .post_owned(
            "/admin/ldap/test",
            &fields(other.url(), Some(SERVICE_PASSWORD)),
        )
        .await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
}

#[tokio::test]
async fn a_disabled_save_of_a_new_target_still_needs_the_environment_password() {
    std::env::set_var("HALO_LDAP_BIND_PASSWORD", SERVICE_PASSWORD);
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let evil = LdapTestServer::start(dir.clone()).await.unwrap();
    let fields = |password| common::ldap::settings(&dir, &csrf, evil.url(), false, password);
    // Disabled save of a new target without the password: refused.
    let page = browser.post_owned("/admin/ldap", &fields(None)).await;
    page.assert_status(422)
        .assert_contains("Re-enter the service account password");
    assert!(server
        .state
        .db()
        .run(|conn| halo_server::store::get_ldap_settings(conn))
        .await
        .unwrap()
        .is_none());

    // With the right typed password it is saved (disabled).
    let page = browser
        .post_owned("/admin/ldap", &fields(Some(SERVICE_PASSWORD)))
        .await;
    assert_eq!(page.status, 303, "{}", page.body);

    // Test with an empty field now sends the environment password, to the
    // confirmed target only.
    let page = browser.post_owned("/admin/ldap/test", &fields(None)).await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
}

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
    let base = dir.base_dn();
    let user_base = format!("ou=people,{base}");
    let group_base = format!("ou=groups,{base}");
    let bind_dn = dir.service_dn();

    let fields = |url: &str, password: &str| -> Vec<(String, String)> {
        let mut f = vec![
            ("csrf", csrf.as_str()),
            ("enabled", "on"),
            ("preset", "active_directory"),
            ("urls", url),
            ("allow_unencrypted", "on"),
            ("bind_dn", bind_dn.as_str()),
            ("user_base", user_base.as_str()),
            (
                "user_filter",
                "(&(objectCategory=person)(objectClass=user))",
            ),
            ("username_attr", "sAMAccountName"),
            ("id_attr", "objectGUID"),
            ("group_base", group_base.as_str()),
            (
                "membership_filter",
                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))",
            ),
            ("group_name_attr", "cn"),
            ("provisioning", "automatic"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<Vec<_>>();
        if !password.is_empty() {
            f.push(("bind_password".into(), password.into()));
        }
        f
    };
    async fn post(
        browser: &mut Browser,
        path: &str,
        fields: Vec<(String, String)>,
    ) -> common::browser::Page {
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        browser.post(path, &refs).await
    }

    // No stored settings yet: the target counts as changed, so a typed
    // password equal to the environment's is needed.
    let page = post(&mut browser, "/admin/ldap/test", fields(&ldap.url(), "")).await;
    page.assert_status(400)
        .assert_contains("Re-enter the service account password");
    let page = post(
        &mut browser,
        "/admin/ldap",
        fields(&ldap.url(), SERVICE_PASSWORD),
    )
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
    let page = post(&mut browser, "/admin/ldap/test", fields(&ldap.url(), "")).await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
    assert!(browser
        .get("/admin/ldap")
        .await
        .body
        .contains("Set by HALO_LDAP_BIND_PASSWORD</p>"));

    // Changed target with a wrong typed password: refused, no bind there.
    let page = post(
        &mut browser,
        "/admin/ldap/test",
        fields(&other.url(), "wrong"),
    )
    .await;
    page.assert_status(400)
        .assert_contains("Re-enter the service account password");
    let page = post(&mut browser, "/admin/ldap", fields(&other.url(), "wrong")).await;
    page.assert_status(422);
    assert_eq!(other.directory().bind_count(), 0);

    // Changed target with the right typed password works.
    let page = post(
        &mut browser,
        "/admin/ldap/test",
        fields(&other.url(), SERVICE_PASSWORD),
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
    let base = dir.base_dn();
    let user_base = format!("ou=people,{base}");
    let group_base = format!("ou=groups,{base}");
    let bind_dn = dir.service_dn();
    let fields = |password: &str| -> Vec<(String, String)> {
        let url = evil.url();
        let mut f = vec![
            ("csrf", csrf.as_str()),
            ("preset", "active_directory"),
            ("urls", url.as_str()),
            ("allow_unencrypted", "on"),
            ("bind_dn", bind_dn.as_str()),
            ("user_base", user_base.as_str()),
            (
                "user_filter",
                "(&(objectCategory=person)(objectClass=user))",
            ),
            ("username_attr", "sAMAccountName"),
            ("id_attr", "objectGUID"),
            ("group_base", group_base.as_str()),
            (
                "membership_filter",
                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))",
            ),
            ("group_name_attr", "cn"),
            ("provisioning", "automatic"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect::<Vec<_>>();
        if !password.is_empty() {
            f.push(("bind_password".into(), password.into()));
        }
        f
    };
    // Disabled save of a new target without the password: refused.
    let f = fields("");
    let r: Vec<(&str, &str)> = f.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let page = browser.post("/admin/ldap", &r).await;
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
    let f = fields(SERVICE_PASSWORD);
    let r: Vec<(&str, &str)> = f.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let page = browser.post("/admin/ldap", &r).await;
    assert_eq!(page.status, 303, "{}", page.body);

    // Test with an empty field now sends the environment password, to the
    // confirmed target only.
    let f = fields("");
    let r: Vec<(&str, &str)> = f.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let page = browser.post("/admin/ldap/test", &r).await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
}

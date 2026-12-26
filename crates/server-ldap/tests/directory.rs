//! The client against `halo-ldap-testserver`, both profiles and every transport.

use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server_ldap::{BindOutcome, Directory, DirectoryError, LdapSettings, Preset};

fn settings_for(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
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
    s
}

async fn plain(profile: Profile) -> (TestDir, LdapTestServer, Directory) {
    let td = TestDir::seeded(profile);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let dir = Directory::new(settings_for(profile, &td, &server.url())).unwrap();
    (td, server, dir)
}

const PROFILES: [Profile; 2] = [Profile::ActiveDirectory, Profile::Generic];

fn gdn(td: &TestDir, name: &str) -> String {
    format!("cn={name},ou=groups,{}", td.base_dn())
}

#[tokio::test]
async fn authenticate_ok_reads_id_username_and_groups() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        let BindOutcome::Ok(u) = dir.authenticate("dana", SEED_PASSWORD).await.unwrap() else {
            panic!("{p:?}: bind failed");
        };
        let seeded = td.user("dana").unwrap();
        assert_eq!(u.dn, seeded.dn);
        assert_eq!(u.username, "dana");
        match p {
            Profile::ActiveDirectory => {
                assert_eq!(u.directory_id.len(), 32);
                let hex: String = seeded.id.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(u.directory_id, hex);
            }
            Profile::Generic => {
                assert_eq!(u.directory_id.as_bytes(), seeded.id.as_slice());
            }
        }
        assert!(!u.disabled);
        assert!(u.in_group(&gdn(&td, "halo-users")));
        assert!(u.in_group(&gdn(&td, "HALO-OPS").replace(", ", ",")));
        assert!(!u.in_group(&gdn(&td, "halo-admins")));
    }
}

#[tokio::test]
async fn authenticate_rejects_wrong_password_unknown_user_and_literal_wildcards() {
    for p in PROFILES {
        let (_td, _s, dir) = plain(p).await;
        assert_eq!(
            dir.authenticate("dana", "nope").await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert_eq!(
            dir.authenticate("nobody", SEED_PASSWORD).await.unwrap(),
            BindOutcome::WrongCredentials
        );
        // A wildcard is data, not a filter.
        assert_eq!(
            dir.authenticate("*", SEED_PASSWORD).await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert_eq!(
            dir.authenticate("d*", SEED_PASSWORD).await.unwrap(),
            BindOutcome::WrongCredentials
        );
    }
}

#[tokio::test]
async fn an_empty_password_makes_no_network_call() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        let before = td.bind_count();
        assert_eq!(
            dir.authenticate("dana", "").await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert_eq!(td.bind_count(), before);
    }
}

#[tokio::test]
async fn a_wrong_password_binds_as_the_user_on_a_fresh_connection() {
    let (td, _s, dir) = plain(Profile::Generic).await;
    // Warm the pool: one service bind.
    dir.find_by_username("dana").await.unwrap();
    let b = td.bind_count();
    dir.authenticate("eli", "wrong").await.unwrap();
    assert_eq!(
        td.bind_count(),
        b + 1,
        "one user bind, service connection reused"
    );
}

#[tokio::test]
async fn disabled_users_are_flagged_and_their_bind_is_refused() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        td.set_disabled("eli", true);
        let u = dir.find_by_username("eli").await.unwrap().unwrap();
        match p {
            // The generic preset has no disabled filter: never disabled.
            Profile::Generic => assert!(!u.disabled),
            Profile::ActiveDirectory => assert!(u.disabled),
        }
        assert_eq!(
            dir.authenticate("eli", SEED_PASSWORD).await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert!(
            !dir.find_by_username("dana")
                .await
                .unwrap()
                .unwrap()
                .disabled
        );
    }
}

#[tokio::test]
async fn generic_disabled_filter_can_be_configured() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.disabled_filter = "(pwdAccountLockedTime=*)".into();
    let dir = Directory::new(s).unwrap();
    td.set_disabled("fay", true);
    assert!(dir.find_by_username("fay").await.unwrap().unwrap().disabled);
    assert!(
        !dir.find_by_username("dana")
            .await
            .unwrap()
            .unwrap()
            .disabled
    );
}

#[tokio::test]
async fn find_by_username_none_and_case_insensitive() {
    for p in PROFILES {
        let (_td, _s, dir) = plain(p).await;
        assert!(dir.find_by_username("nobody").await.unwrap().is_none());
        assert!(dir.find_by_username("DANA").await.unwrap().is_some());
        assert!(dir.find_by_username("*").await.unwrap().is_none());
    }
}

#[tokio::test]
async fn find_by_ids_returns_the_ones_found() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        let dana = dir.find_by_username("dana").await.unwrap().unwrap();
        let fay = dir.find_by_username("fay").await.unwrap().unwrap();
        td.set_disabled("fay", true);
        let ids = vec![
            dana.directory_id.clone(),
            fay.directory_id.to_uppercase(),
            "00".repeat(16),
            "not-hex".to_string(),
        ];
        let found = dir.find_by_ids(&ids).await.unwrap();
        assert_eq!(found.len(), 2, "{p:?}: {found:?}");
        assert_eq!(found[&dana.directory_id].username, "dana");
        assert!(found[&dana.directory_id].in_group(&gdn(&td, "halo-users")));
        assert_eq!(found[&fay.directory_id].username, "fay");
        assert_eq!(
            found[&fay.directory_id].disabled,
            p == Profile::ActiveDirectory
        );
        assert!(dir.find_by_ids(&[]).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn find_by_ids_batches_over_fifty() {
    let (td, _s, dir) = plain(Profile::ActiveDirectory).await;
    let mut ids = Vec::new();
    for i in 0..120 {
        let u = td.add_user(&format!("bulk{i}"), "pw");
        ids.push(u.id.iter().map(|b| format!("{b:02x}")).collect::<String>());
    }
    let found = dir.find_by_ids(&ids).await.unwrap();
    assert_eq!(found.len(), 120);
    for id in &ids {
        assert!(found.contains_key(id));
    }
}

#[tokio::test]
async fn ad_groups_include_nested_membership_generic_only_direct() {
    let (td, _s, ad) = plain(Profile::ActiveDirectory).await;
    let eli = ad.find_by_username("eli").await.unwrap().unwrap();
    assert!(eli.in_group(&gdn(&td, "ops-inner")));
    assert!(
        eli.in_group(&gdn(&td, "halo-ops")),
        "nested through ops-inner"
    );
    assert!(eli.in_group(&gdn(&td, "halo-users")));

    let (td, _s, generic) = plain(Profile::Generic).await;
    let eli = generic.find_by_username("eli").await.unwrap().unwrap();
    assert!(eli.in_group(&gdn(&td, "ops-inner")));
    assert!(
        !eli.in_group(&gdn(&td, "halo-ops")),
        "generic is direct only"
    );
}

#[tokio::test]
async fn renamed_users_are_found_by_id() {
    let (td, _s, dir) = plain(Profile::Generic).await;
    let before = dir.find_by_username("dana").await.unwrap().unwrap();
    td.rename("dana", "dana2");
    let found = dir
        .find_by_ids(std::slice::from_ref(&before.directory_id))
        .await
        .unwrap();
    assert_eq!(found[&before.directory_id].username, "dana2");
    assert!(found[&before.directory_id].in_group(&gdn(&td, "halo-users")));
}

#[tokio::test]
async fn search_users_by_prefix_escapes_wildcards() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        td.add_user("danny", "pw");
        let mut names: Vec<_> = dir
            .search_users("dan", 10)
            .await
            .unwrap()
            .into_iter()
            .map(|u| u.username)
            .collect();
        names.sort();
        assert_eq!(names, ["dana", "danny"]);
        assert_eq!(dir.search_users("dan", 1).await.unwrap().len(), 1);
        assert!(dir.search_users("dan", 0).await.unwrap().is_empty());
        assert!(dir.search_users("*", 10).await.unwrap().is_empty());
        assert!(dir.search_users("d*", 10).await.unwrap().is_empty());
        assert_eq!(dir.search_users("", 10).await.unwrap().len(), 4);
        assert!(dir
            .search_users("dan", 10)
            .await
            .unwrap()
            .iter()
            .all(|u| u.groups.is_empty()));
    }
}

#[tokio::test]
async fn search_groups_by_prefix() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        let mut got: Vec<_> = dir
            .search_groups("halo-", 10)
            .await
            .unwrap()
            .into_iter()
            .map(|g| (g.name, g.dn))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("halo-admins".to_string(), gdn(&td, "halo-admins")),
                ("halo-ops".to_string(), gdn(&td, "halo-ops")),
                ("halo-users".to_string(), gdn(&td, "halo-users")),
            ]
        );
        assert_eq!(dir.search_groups("halo-", 2).await.unwrap().len(), 2);
        assert!(dir.search_groups("*", 10).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn service_connections_are_pooled() {
    let (td, _s, dir) = plain(Profile::ActiveDirectory).await;
    for _ in 0..5 {
        dir.find_by_username("dana").await.unwrap();
    }
    assert_eq!(td.bind_count(), 1);
}

#[tokio::test]
async fn a_dropped_connection_is_replaced() {
    let (td, server, dir) = plain(Profile::Generic).await;
    dir.find_by_username("dana").await.unwrap();
    server.set_unreachable(true);
    assert!(matches!(
        dir.find_by_username("dana").await,
        Err(DirectoryError::Unreachable(_))
    ));
    server.set_unreachable(false);
    assert!(dir.find_by_username("dana").await.unwrap().is_some());
    assert!(td.bind_count() >= 2);
}

#[tokio::test]
async fn a_bad_service_password_is_service_bind() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.bind_password = "wrong".into();
    let dir = Directory::new(s).unwrap();
    assert!(matches!(
        dir.find_by_username("dana").await,
        Err(DirectoryError::ServiceBind)
    ));
    // An empty service password is never sent.
    let before = td.bind_count();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.bind_password = String::new();
    let dir = Directory::new(s).unwrap();
    assert!(matches!(
        dir.find_by_username("dana").await,
        Err(DirectoryError::ServiceBind)
    ));
    assert_eq!(td.bind_count(), before);
}

#[tokio::test]
async fn an_unbalanced_filter_is_refused_by_new() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.user_filter = "(&(objectClass=inetOrgPerson)".into(); // unbalanced
    assert!(Directory::new(s).is_err());
}

#[tokio::test]
async fn unreachable_directory() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    server.set_unreachable(true);
    let dir = Directory::new(settings_for(Profile::Generic, &td, &server.url())).unwrap();
    assert!(matches!(
        dir.authenticate("dana", SEED_PASSWORD).await,
        Err(DirectoryError::Unreachable(_))
    ));
}

#[tokio::test]
async fn failover_skips_a_dead_url_but_not_a_bind_error() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.urls = vec!["ldap://127.0.0.1:1".into(), server.url()];
    let dir = Directory::new(s.clone()).unwrap();
    assert!(dir.find_by_username("dana").await.unwrap().is_some());
    assert!(matches!(
        dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
        BindOutcome::Ok(_)
    ));

    // A refused service bind on the first URL does not fail over.
    let other = TestDir::seeded(Profile::Generic);
    let live = LdapTestServer::start(other).await.unwrap();
    s.urls = vec![live.url(), server.url()];
    s.bind_password = "wrong".into();
    let dir = Directory::new(s).unwrap();
    assert!(matches!(
        dir.find_by_username("dana").await,
        Err(DirectoryError::ServiceBind)
    ));
}

// ---- transports ----------------------------------------------------------

fn tls_settings(profile: Profile, td: &TestDir, url: &str, ca: &TestCa) -> LdapSettings {
    let mut s = settings_for(profile, td, url);
    s.allow_unencrypted = false;
    s.custom_ca_pem = Some(ca.cert_pem());
    s
}

#[tokio::test]
async fn ldaps_with_the_ca_trusted() {
    for p in PROFILES {
        let ca = TestCa::new();
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
            .await
            .unwrap();
        assert!(server.url().starts_with("ldaps://localhost:"));
        let dir = Directory::new(tls_settings(p, &td, &server.url(), &ca)).unwrap();
        assert!(matches!(
            dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
            BindOutcome::Ok(_)
        ));
        // CA-only works too.
        let mut s = tls_settings(p, &td, &server.url(), &ca);
        s.custom_ca_only = true;
        let dir = Directory::new(s).unwrap();
        assert!(dir.find_by_username("eli").await.unwrap().is_some());
    }
}

#[tokio::test]
async fn ldaps_is_refused_without_the_ca() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = tls_settings(Profile::Generic, &td, &server.url(), &ca);
    s.custom_ca_pem = None;
    let dir = Directory::new(s).unwrap();
    let err = dir.find_by_username("dana").await.unwrap_err();
    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
    assert_eq!(
        td.bind_count(),
        0,
        "no credentials sent over an untrusted channel"
    );
}

#[tokio::test]
async fn custom_ca_only_refuses_a_certificate_from_another_ca() {
    let ca = TestCa::new();
    let other = TestCa::new();
    let td = TestDir::seeded(Profile::ActiveDirectory);
    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = tls_settings(Profile::ActiveDirectory, &td, &server.url(), &other);
    s.custom_ca_only = true;
    let dir = Directory::new(s).unwrap();
    let err = dir.find_by_username("dana").await.unwrap_err();
    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
}

#[tokio::test]
async fn the_host_name_is_verified() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start_ldaps(
        td.clone(),
        ca.server_config_with_sans(&["not-localhost.example"]),
    )
    .await
    .unwrap();
    let dir = Directory::new(tls_settings(Profile::Generic, &td, &server.url(), &ca)).unwrap();
    assert!(matches!(
        dir.find_by_username("dana").await,
        Err(DirectoryError::Tls(_))
    ));
}

#[tokio::test]
async fn starttls_is_used_for_ldap_urls() {
    for p in PROFILES {
        let ca = TestCa::new();
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
            .await
            .unwrap();
        assert!(server.url().starts_with("ldap://localhost:"));
        let dir = Directory::new(tls_settings(p, &td, &server.url(), &ca)).unwrap();
        assert!(matches!(
            dir.authenticate("fay", SEED_PASSWORD).await.unwrap(),
            BindOutcome::Ok(_)
        ));
        assert!(server.starttls_used());
    }
}

#[tokio::test]
async fn starttls_with_an_untrusted_certificate_is_a_tls_error() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = tls_settings(Profile::Generic, &td, &server.url(), &ca);
    s.custom_ca_pem = None;
    let dir = Directory::new(s).unwrap();
    let err = dir.find_by_username("dana").await.unwrap_err();
    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
    assert_eq!(td.bind_count(), 0);
}

#[tokio::test]
async fn plain_ldap_needs_allow_unencrypted() {
    let (td, server, _dir) = plain(Profile::Generic).await;
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.allow_unencrypted = false;
    let dir = Directory::new(s).unwrap();
    let err = dir.authenticate("dana", SEED_PASSWORD).await.unwrap_err();
    assert!(matches!(err, DirectoryError::Unencrypted), "{err:?}");
    assert_eq!(td.bind_count(), 0);
}

#[test]
fn directory_is_send_sync_clone() {
    fn ok<T: Send + Sync + Clone>() {}
    ok::<Directory>();
}

#[tokio::test]
async fn referrals_in_the_answer_are_skipped() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        td.add_referral(&td.base_dn(), "ldap://elsewhere.example/dc=x");
        td.add_referral(
            &format!("ou=people,{}", td.base_dn()),
            "ldap://other.example/",
        );
        assert!(matches!(
            dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
            BindOutcome::Ok(_)
        ));
        assert_eq!(dir.search_users("", 10).await.unwrap().len(), 3);
        assert_eq!(dir.search_groups("halo-", 10).await.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn ambiguous_username_is_rejected_with_and_without_a_server_size_limit() {
    for p in PROFILES {
        let td = TestDir::new(p, "dc=halo,dc=test");
        td.add_user("first", SEED_PASSWORD);
        td.add_user("second", SEED_PASSWORD);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let mut settings = settings_for(p, &td, &server.url());
        // Both entries match "person" and either would accept the password.
        settings.username_attr = "objectClass".to_string();
        let dir = Directory::new(settings).unwrap();
        assert_eq!(
            dir.authenticate("person", SEED_PASSWORD).await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert!(dir.find_by_username("person").await.unwrap().is_none());
        assert_eq!(td.bind_count(), 1, "only the service account should bind");

        td.set_server_size_limit(1);
        let err = dir.authenticate("person", SEED_PASSWORD).await.unwrap_err();
        assert!(matches!(err, DirectoryError::Protocol(m) if m.contains("size limit")));
        assert_eq!(td.bind_count(), 1, "only the service account should bind");
        let err = dir.find_by_username("person").await.unwrap_err();
        assert!(matches!(err, DirectoryError::Protocol(m) if m.contains("size limit")));
    }
}

#[tokio::test]
async fn a_server_side_size_limit_is_an_error_never_a_partial_answer() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        let dana = dir.find_by_username("dana").await.unwrap().unwrap();
        let eli = dir.find_by_username("eli").await.unwrap().unwrap();
        td.set_server_size_limit(1);
        let err = dir
            .find_by_ids(&[dana.directory_id, eli.directory_id])
            .await
            .unwrap_err();
        assert!(
            matches!(&err, DirectoryError::Protocol(m) if m.contains("size limit")),
            "{err:?}"
        );
        // Groups: dana is in several; the membership search has no limit of its own.
        let err = dir.find_by_username("dana").await.unwrap_err();
        assert!(matches!(err, DirectoryError::Protocol(_)), "{err:?}");
        // Suggestions tolerate a server cap below the requested limit.
        assert_eq!(dir.search_users("", 2).await.unwrap().len(), 1);
        assert_eq!(dir.search_groups("halo-", 2).await.unwrap().len(), 1);
        assert_eq!(dir.search_groups("halo-", 1).await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_whitespace_password_is_a_real_password() {
    for p in PROFILES {
        let (td, _s, dir) = plain(p).await;
        dir.find_by_username("dana").await.unwrap(); // warm the pool
        let before = td.bind_count();
        assert_eq!(
            dir.authenticate("dana", "   ").await.unwrap(),
            BindOutcome::WrongCredentials
        );
        assert_eq!(td.bind_count(), before + 1);
    }
}

#[tokio::test]
async fn concurrent_lookups_share_at_most_four_connections() {
    let (td, _s, dir) = plain(Profile::Generic).await;
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let d = dir.clone();
        tasks.push(tokio::spawn(async move {
            d.find_by_username("dana").await.unwrap().unwrap()
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert!(td.bind_count() <= 4, "binds: {}", td.bind_count());
}

//! Test connection against `halo-ldap-testserver`.

use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server_ldap::{test_connection, LdapSettings, Preset, StepStatus, TestReport};

const PROFILES: [Profile; 2] = [Profile::ActiveDirectory, Profile::Generic];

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

fn gdn(td: &TestDir, name: &str) -> String {
    format!("cn={name},ou=groups,{}", td.base_dn())
}

fn statuses(r: &TestReport) -> Vec<StepStatus> {
    r.steps.iter().map(|s| s.status.clone()).collect()
}

use StepStatus::{Failed, Ok as Pass, Skipped};

#[tokio::test]
async fn all_steps_pass_on_plain_ldap_without_a_certificate() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let r = test_connection(&settings_for(p, &td, &server.url()), Some("dana")).await;
        assert_eq!(statuses(&r), vec![Pass; 5], "{p:?}: {:?}", r.steps);
        assert!(r.passed());
        let names: Vec<_> = r.steps.iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "Connect and TLS",
                "Service bind",
                "User base readable",
                "Test user",
                "Group search"
            ]
        );
        assert!(r.certificate.is_none());
        let u = r.test_user.unwrap();
        assert_eq!(u.user.username, "dana");
        assert!(u.allowed);
        assert!(!u.admin);
    }
}

/// Seconds since the epoch for a `YYYY-MM-DDTHH:MM:SSZ` timestamp.
fn unix_of(ts: &str) -> i64 {
    assert_eq!(ts.len(), 20, "{ts}");
    assert!(ts.ends_with('Z') && &ts[10..11] == "T", "{ts}");
    let n = |r: std::ops::Range<usize>| ts[r].parse::<i64>().expect(ts);
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

fn assert_cert(r: &TestReport) {
    let c = r.certificate.as_ref().expect("certificate");
    // The leaf's CN is fixed; "localhost" is only a subject alternative name.
    assert!(c.subject.contains("Halo Test LDAP server"), "{c:?}");
    assert!(c.issuer.contains("Halo Test LDAP CA"), "{c:?}");
    assert_ne!(c.subject, c.issuer);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(unix_of(&c.not_after) > now, "{c:?}");
}

#[tokio::test]
async fn ldaps_and_starttls_pass_and_show_the_certificate() {
    for p in PROFILES {
        let ca = TestCa::new();
        let td = TestDir::seeded(p);
        let ldaps = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
            .await
            .unwrap();
        let starttls =
            LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
                .await
                .unwrap();
        for url in [ldaps.url(), starttls.url()] {
            let mut s = settings_for(p, &td, &url);
            s.allow_unencrypted = false;
            s.custom_ca_pem = Some(ca.cert_pem());
            let r = test_connection(&s, Some("eli")).await;
            assert_eq!(statuses(&r), vec![Pass; 5], "{p:?} {url}: {:?}", r.steps);
            assert_cert(&r);
        }
        assert!(starttls.starttls_used());
    }
}

#[tokio::test]
async fn untrusted_certificate_fails_step_one() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.allow_unencrypted = false;
    let r = test_connection(&s, None).await;
    assert_eq!(
        statuses(&r),
        vec![Failed, Skipped, Skipped, Skipped, Skipped]
    );
    assert!(r.certificate.is_none());
    assert!(!r.passed());
}

#[tokio::test]
async fn wrong_service_password_fails_the_bind_and_skips_the_rest() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let mut s = settings_for(p, &td, &server.url());
        s.bind_password = "wrong".to_string();
        let r = test_connection(&s, Some("dana")).await;
        assert_eq!(statuses(&r), vec![Pass, Failed, Skipped, Skipped, Skipped]);
        assert!(!r.passed());
        assert!(r.test_user.is_none());
        assert_eq!(
            r.steps[1].detail,
            "The directory refused the service account's bind (check the bind DN and password)"
        );
        assert!(!format!("{r:?}").contains(SERVICE_PASSWORD));
        assert!(!format!("{r:?}").contains("wrong"));
    }
}

#[tokio::test]
async fn a_filtered_user_base_fails_step_three() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let settings = settings_for(p, &td, &server.url());
        td.hide_entry(&settings.user_base);
        let r = test_connection(&settings, Some("dana")).await;
        assert_eq!(
            statuses(&r),
            vec![Pass, Pass, Failed, Skipped, Pass],
            "{p:?}"
        );
        assert!(r.steps[2].detail.contains("no visible entry"));
        assert!(!r.passed());
    }
}

#[tokio::test]
async fn bad_user_base_fails_step_three() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let mut s = settings_for(p, &td, &server.url());
        s.user_base = format!("ou=nowhere,{}", td.base_dn());
        let r = test_connection(&s, Some("dana")).await;
        assert_eq!(
            statuses(&r),
            vec![Pass, Pass, Failed, Skipped, Pass],
            "{p:?}"
        );
    }
}

#[tokio::test]
async fn unknown_test_user_fails_step_four_with_not_found() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let r = test_connection(&settings_for(p, &td, &server.url()), Some("nobody")).await;
        assert_eq!(statuses(&r), vec![Pass, Pass, Pass, Failed, Pass]);
        assert!(r.steps[3].detail.contains("not found"));
        assert!(r.test_user.is_none());
    }
}

#[tokio::test]
async fn no_test_user_skips_step_four() {
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start(td.clone()).await.unwrap();
    let r = test_connection(&settings_for(Profile::Generic, &td, &server.url()), None).await;
    assert_eq!(statuses(&r), vec![Pass, Pass, Pass, Skipped, Pass]);
    assert_eq!(r.steps[3].detail, "No test user given");
    assert!(r.passed());
}

#[tokio::test]
async fn disabled_user_is_not_allowed_and_required_group_counts() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        td.set_disabled("fay", true);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let mut s = settings_for(p, &td, &server.url());
        if p == Profile::Generic {
            s.disabled_filter = "(pwdAccountLockedTime=*)".into();
        }
        let r = test_connection(&s, Some("fay")).await;
        let u = r.test_user.unwrap();
        assert!(u.user.disabled);
        assert!(!u.allowed);

        s.required_group = Some(gdn(&td, "halo-ops"));
        let dana = test_connection(&s, Some("dana")).await.test_user.unwrap();
        assert!(dana.allowed, "dana is in halo-ops");
        s.required_group = Some(gdn(&td, "halo-admins"));
        let dana = test_connection(&s, Some("dana")).await.test_user.unwrap();
        assert!(!dana.allowed);
    }
}

#[tokio::test]
async fn admin_group_member_is_admin() {
    for p in PROFILES {
        let td = TestDir::seeded(p);
        let dana = td.user("dana").unwrap();
        td.add_member("halo-admins", &dana.dn);
        let server = LdapTestServer::start(td.clone()).await.unwrap();
        let mut s = settings_for(p, &td, &server.url());
        s.admin_group = Some(gdn(&td, "halo-admins"));
        let r = test_connection(&s, Some("dana")).await;
        assert!(r.test_user.unwrap().admin, "{p:?}");
        let r = test_connection(&s, Some("eli")).await;
        assert!(!r.test_user.unwrap().admin);
    }
}

#[tokio::test]
async fn unreachable_server_fails_step_one() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::ActiveDirectory);
    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
        .await
        .unwrap();
    let mut s = settings_for(Profile::ActiveDirectory, &td, &server.url());
    s.allow_unencrypted = false;
    s.custom_ca_pem = Some(ca.cert_pem());
    server.set_unreachable(true);
    let r = test_connection(&s, Some("dana")).await;
    assert_eq!(
        statuses(&r),
        vec![Failed, Skipped, Skipped, Skipped, Skipped]
    );

    // A port nobody listens on.
    let url = server.url();
    drop(server);
    s.urls = vec![url];
    let r = test_connection(&s, None).await;
    assert_eq!(
        statuses(&r),
        vec![Failed, Skipped, Skipped, Skipped, Skipped]
    );
}

#[tokio::test]
async fn hostname_mismatch_fails_step_one() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    let server = LdapTestServer::start_ldaps(
        td.clone(),
        ca.server_config_with_sans(&["ldap.other.example"]),
    )
    .await
    .unwrap();
    let mut s = settings_for(Profile::Generic, &td, &server.url());
    s.allow_unencrypted = false;
    s.custom_ca_pem = Some(ca.cert_pem());
    let r = test_connection(&s, Some("dana")).await;
    assert_eq!(
        statuses(&r),
        vec![Failed, Skipped, Skipped, Skipped, Skipped]
    );
    assert!(r.certificate.is_none());
}

#[tokio::test]
async fn a_failed_tls_url_leaves_no_stale_certificate_for_a_plain_one() {
    let ca = TestCa::new();
    let td = TestDir::seeded(Profile::Generic);
    // Trusted CA but wrong name: the handshake fails after the server sent its certificate.
    let bad = LdapTestServer::start_ldaps(
        td.clone(),
        ca.server_config_with_sans(&["ldap.other.example"]),
    )
    .await
    .unwrap();
    // A second TLS server whose CA is untrusted would also do; plain is the case at risk.
    let plain = LdapTestServer::start(td.clone()).await.unwrap();
    let mut s = settings_for(Profile::Generic, &td, &bad.url());
    s.urls.push(plain.url());
    s.custom_ca_pem = Some(ca.cert_pem());
    let r = test_connection(&s, Some("dana")).await;
    assert_eq!(statuses(&r), vec![Pass; 5], "{:?}", r.steps);
    assert!(r.certificate.is_none());
    assert!(
        r.steps[0].detail.contains("without TLS"),
        "{}",
        r.steps[0].detail
    );
}

#[tokio::test]
async fn incomplete_settings_fail_step_one_with_the_message() {
    let mut s = LdapSettings::preset_defaults(Preset::Generic);
    s.urls.clear();
    let r = test_connection(&s, Some("dana")).await;
    assert_eq!(
        statuses(&r),
        vec![Failed, Skipped, Skipped, Skipped, Skipped]
    );
    assert!(!r.steps[0].detail.is_empty());
    let _ = SEED_PASSWORD;
}

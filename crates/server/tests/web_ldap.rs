//! Web admin: the Directory page (LDAP settings, test connection, presets
//! and the sync panel), against the in-process server and the test directory.

mod common;

use common::browser::Browser;
use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
use halo_server::admin;
use halo_server::store::{self, SyncCounts, SyncOutcome, SyncStatus};
use halo_server::testing::TestServer;
use halo_server_ldap::{LdapSettings, Preset};

struct Env {
    server: TestServer,
    browser: Browser,
    csrf: String,
    ldap: LdapTestServer,
    dir: TestDir,
}

async fn env() -> Env {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    Env {
        server,
        browser,
        csrf,
        ldap,
        dir,
    }
}

impl Env {
    /// The form's fields for the test directory; `tweak` edits them by name.
    fn fields(&self, tweak: &[(&str, &str)]) -> Vec<(String, String)> {
        let base = self.dir.base_dn();
        let mut fields: Vec<(String, String)> = [
            ("csrf", self.csrf.clone()),
            ("enabled", "on".into()),
            ("preset", "active_directory".into()),
            ("urls", self.ldap.url()),
            ("allow_unencrypted", "on".into()),
            ("bind_dn", self.dir.service_dn()),
            ("bind_password", SERVICE_PASSWORD.into()),
            ("user_base", format!("ou=people,{base}")),
            (
                "user_filter",
                "(&(objectCategory=person)(objectClass=user))".into(),
            ),
            ("username_attr", "sAMAccountName".into()),
            ("id_attr", "objectGUID".into()),
            (
                "disabled_filter",
                "(userAccountControl:1.2.840.113556.1.4.803:=2)".into(),
            ),
            ("group_base", format!("ou=groups,{base}")),
            (
                "membership_filter",
                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))".into(),
            ),
            ("group_name_attr", "cn".into()),
            ("provisioning", "automatic".into()),
            ("require_totp", "on".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (name, value) in tweak {
            fields.retain(|(k, _)| k != name);
            if !value.is_empty() || *name == "bind_password" {
                fields.push((name.to_string(), value.to_string()));
            }
        }
        fields
    }

    async fn post(&mut self, path: &str, fields: Vec<(String, String)>) -> common::browser::Page {
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        self.browser.post(path, &refs).await
    }

    async fn stored(&self) -> Option<LdapSettings> {
        self.server
            .state
            .db()
            .run(|conn| store::get_ldap_settings(conn))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn page_needs_a_session_and_shows_the_empty_form() {
    let server = TestServer::start().await;
    let mut anon = Browser::new(&server);
    let page = anon.get("/admin/ldap").await;
    assert_ne!(page.status, 200);

    let mut e = env().await;
    let page = e.browser.get("/admin/ldap").await;
    page.assert_status(200)
        .assert_contains(">Directory</a>")
        .assert_contains("No password is stored yet.")
        .assert_contains("No sync has run yet.");
    assert_eq!(
        page.headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store"
    );
    assert!(!page.body.contains("<script>"));
    assert_eq!(page.field("username_attr"), "sAMAccountName");
}

#[tokio::test]
async fn every_post_needs_the_csrf_token() {
    let mut e = env().await;
    for path in [
        "/admin/ldap",
        "/admin/ldap/test",
        "/admin/ldap/preset",
        "/admin/ldap/sync",
        "/admin/ldap/sync/apply",
    ] {
        e.browser.post(path, &[]).await.assert_status(403);
        e.browser
            .post(path, &[("csrf", "wrong")])
            .await
            .assert_status(403);
    }
    assert!(e.stored().await.is_none());
}

#[tokio::test]
async fn saving_enables_the_directory_and_never_shows_the_password() {
    let mut e = env().await;
    let fields = e.fields(&[]);
    let page = e.post("/admin/ldap", fields).await;
    assert_eq!(page.status, 303, "{}", page.body);
    let page = e.browser.get(page.location()).await;
    page.assert_status(200)
        .assert_contains("Saved.")
        .assert_contains("A password is stored. Leave empty to keep it.");
    assert!(!page.body.contains(SERVICE_PASSWORD));
    let stored = e.stored().await.unwrap();
    assert!(stored.enabled);
    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
    assert_eq!(stored.preset, Preset::ActiveDirectory);
    assert!(e.server.state.directory_generation() > 0);

    // An empty password field keeps the stored one.
    let fields = e.fields(&[("bind_password", ""), ("require_totp", "")]);
    let page = e.post("/admin/ldap", fields).await;
    assert_eq!(page.status, 303);
    let stored = e.stored().await.unwrap();
    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
    assert!(!stored.require_totp);
}

#[tokio::test]
async fn enabling_is_refused_when_the_connection_test_fails() {
    let mut e = env().await;
    let fields = e.fields(&[("bind_password", "wrong-password"), ("bind_dn", "cn=halo")]);
    let page = e.post("/admin/ldap", fields).await;
    page.assert_status(422)
        .assert_contains("The connection test failed, so the directory was not enabled.")
        .assert_contains("Connect and TLS")
        .assert_contains("Service bind");
    assert!(!page.body.contains("wrong-password"));
    // Unsaved form values come back; nothing was stored.
    assert_eq!(page.field("bind_dn"), "cn=halo");
    assert_eq!(
        page.field("user_base"),
        format!("ou=people,{}", e.dir.base_dn())
    );
    assert!(e.stored().await.is_none());

    // Unreachable directory: fails fast and still re-renders.
    let fields = e.fields(&[("urls", "ldap://127.0.0.1:1")]);
    let page = e.post("/admin/ldap", fields).await;
    page.assert_status(422);
    assert!(e.stored().await.is_none());

    // Saving with Enabled off needs no passing test.
    let fields = e.fields(&[("urls", "ldap://127.0.0.1:1"), ("enabled", "")]);
    let page = e.post("/admin/ldap", fields).await;
    assert_eq!(page.status, 303);
    assert!(!e.stored().await.unwrap().enabled);
}

#[tokio::test]
async fn invalid_settings_are_rejected_with_the_form_kept() {
    let mut e = env().await;
    let fields = e.fields(&[("membership_filter", "(member={x})"), ("enabled", "")]);
    let page = e.post("/admin/ldap", fields).await;
    page.assert_status(400)
        .assert_contains("The membership filter must contain {user_dn}.");
    assert_eq!(page.field("membership_filter"), "(member={x})");
    assert!(e.stored().await.is_none());
}

#[tokio::test]
async fn test_connection_renders_the_report_and_saves_nothing() {
    let mut e = env().await;
    let fields = e.fields(&[("test_username", "dana")]);
    let page = e.post("/admin/ldap/test", fields).await;
    page.assert_status(200)
        .assert_contains("Connection test: passed")
        .assert_contains("Connect and TLS")
        .assert_contains("Service bind")
        .assert_contains("Test user")
        .assert_contains("<td>\u{2713}</td>")
        .assert_contains(" ms</td>");
    assert!(!page.body.contains(SERVICE_PASSWORD));
    assert_eq!(page.field("test_username"), "dana");
    assert!(e.stored().await.is_none());

    // A failing test is shown as a failure.
    let fields = e.fields(&[("bind_password", "nope")]);
    let page = e.post("/admin/ldap/test", fields).await;
    page.assert_status(200)
        .assert_contains("Connection test: failed")
        .assert_contains("The connection test failed. Nothing was saved.");
    assert!(!page.body.contains("nope</"));
    assert!(e.stored().await.is_none());
}

#[tokio::test]
async fn a_test_user_with_an_invalid_halo_username_is_flagged() {
    let mut e = env().await;
    e.dir
        .add_user("bad name", halo_ldap_testserver::SEED_PASSWORD);
    let fields = e.fields(&[("test_username", "bad name")]);
    let page = e.post("/admin/ldap/test", fields).await;
    page.assert_status(200)
        .assert_contains("Connection test: failed")
        .assert_contains("Can&#39;t sign in: the directory username isn&#39;t valid in Halo");
}

#[tokio::test]
async fn test_connection_uses_the_stored_password_when_the_field_is_empty() {
    let mut e = env().await;
    let fields = e.fields(&[]);
    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
    let fields = e.fields(&[("bind_password", "")]);
    let page = e.post("/admin/ldap/test", fields).await;
    page.assert_status(200)
        .assert_contains("Connection test: passed");
}

#[tokio::test]
async fn preset_buttons_fill_the_fields_unsaved() {
    let mut e = env().await;
    let mut fields = e.fields(&[("username_attr", "x"), ("bind_dn", "cn=typed")]);
    fields.push(("fill".into(), "generic".into()));
    let page = e.post("/admin/ldap/preset", fields).await;
    page.assert_status(200).assert_contains("Preset filled in.");
    assert_eq!(page.field("username_attr"), "uid");
    assert_eq!(page.field("id_attr"), "entryUUID");
    assert_eq!(page.field("bind_dn"), "cn=typed", "other fields are kept");
    assert!(page.body.contains("<option value=\"generic\" selected>"));
    assert!(e.stored().await.is_none());

    let mut fields = e.fields(&[("username_attr", "x")]);
    fields.push(("fill".into(), "active_directory".into()));
    let page = e.post("/admin/ldap/preset", fields).await;
    assert_eq!(page.field("username_attr"), "sAMAccountName");
}

#[tokio::test]
async fn plain_ldap_shows_a_red_banner() {
    let mut e = env().await;
    let fields = e.fields(&[("enabled", "")]);
    let page = e.post("/admin/ldap", fields).await;
    assert_eq!(page.status, 303);
    let page = e.browser.get("/admin/ldap").await;
    page.assert_contains("Plain ldap:// is allowed");
    let fields = e.fields(&[("enabled", ""), ("allow_unencrypted", "")]);
    e.post("/admin/ldap", fields).await;
    let page = e.browser.get("/admin/ldap").await;
    assert!(!page.body.contains("Plain ldap:// is allowed"));
}

async fn put_status(e: &Env, status: SyncStatus) {
    e.server
        .state
        .db()
        .run(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO ldap_sync (id, started_at, finished_at, outcome, counts, error, paused_gone)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    status.started_at,
                    status.finished_at,
                    match status.outcome {
                        SyncOutcome::Ok => "ok",
                        SyncOutcome::Failed => "failed",
                        SyncOutcome::Paused => "paused",
                    },
                    serde_json::to_string(&status.counts).unwrap(),
                    status.error,
                    status.paused_gone,
                ],
            )
            .map(|_| ())
            .map_err(halo_server::StoreError::from)
        })
        .await
        .unwrap();
}

fn status(outcome: SyncOutcome, error: Option<&str>) -> SyncStatus {
    SyncStatus {
        started_at: Some(1_700_000_000),
        finished_at: Some(1_700_000_060),
        outcome,
        counts: SyncCounts {
            checked: 12,
            disabled: 1,
            ..SyncCounts::default()
        },
        error: error.map(str::to_string),
        paused_gone: None,
    }
}

#[tokio::test]
async fn sync_panel_shows_each_outcome() {
    let mut e = env().await;
    let fields = e.fields(&[]);
    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);

    put_status(&e, status(SyncOutcome::Ok, None)).await;
    let page = e.browser.get("/admin/ldap").await;
    page.assert_contains("<strong class=\"step-ok\">Ok</strong>")
        .assert_contains("Checked 12, disabled 1")
        .assert_contains("Sync now");
    assert!(!page.body.contains("Apply anyway"));

    put_status(
        &e,
        status(SyncOutcome::Ok, Some("The last admin was kept enabled.")),
    )
    .await;
    e.browser
        .get("/admin/ldap")
        .await
        .assert_contains("The last admin was kept enabled.");

    put_status(
        &e,
        status(SyncOutcome::Failed, Some("directory unreachable")),
    )
    .await;
    e.browser
        .get("/admin/ldap")
        .await
        .assert_contains("Failed")
        .assert_contains("directory unreachable");

    let mut paused = status(
        SyncOutcome::Paused,
        Some("Paused: 40 users are gone and 2 would be newly disabled."),
    );
    paused.paused_gone = Some(0);
    put_status(&e, paused).await;
    e.browser
        .get("/admin/ldap")
        .await
        .assert_contains("Paused: 40 users are gone and 2 would be newly disabled.")
        .assert_contains("Apply anyway")
        .assert_contains("Keep paused")
        .assert_contains("action=\"/admin/ldap/sync/apply\"");
}

#[tokio::test]
async fn sync_buttons_request_runs() {
    let mut e = env().await;
    let csrf = e.csrf.clone();
    let page = e
        .browser
        .submit("/admin/ldap/sync", &[("csrf", &csrf)])
        .await;
    page.assert_status(200).assert_contains("Sync requested.");
    let page = e
        .browser
        .submit("/admin/ldap/sync/apply", &[("csrf", &csrf)])
        .await;
    page.assert_status(200)
        .assert_contains("Applying the paused sync.");
}

#[tokio::test]
async fn sync_interval_is_set_on_the_sessions_form_within_bounds() {
    let mut e = env().await;
    let csrf = e.csrf.clone();
    let page = e.browser.get("/admin/settings").await;
    assert_eq!(page.field("directory_sync_minutes"), "60");
    for (value, ok) in [
        ("4", false),
        ("1441", false),
        ("abc", false),
        ("5", true),
        ("1440", true),
    ] {
        let page = e
            .browser
            .submit(
                "/admin/settings/sessions",
                &[
                    ("csrf", &csrf),
                    ("access_ttl_minutes", "60"),
                    ("idle_limit_days", "30"),
                    ("passphrase_every_days", ""),
                    ("directory_sync_minutes", value),
                ],
            )
            .await;
        if ok {
            page.assert_contains("Saved.");
            let stored = admin::get_settings(&e.server.state).await.unwrap();
            assert_eq!(
                stored.directory_sync_secs,
                value.parse::<i64>().unwrap() * 60
            );
        } else {
            page.assert_contains("directory sync interval");
            assert_eq!(page.field("directory_sync_minutes"), value);
        }
    }
}

const REENTER: &str = "Re-enter the service account password to use a different server or account.";

async fn save_stored(e: &mut Env) {
    let fields = e.fields(&[]);
    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
}

#[tokio::test]
async fn the_stored_password_is_never_sent_to_a_changed_target() {
    let mut e = env().await;
    save_stored(&mut e).await;
    let other = LdapTestServer::start(TestDir::seeded(Profile::ActiveDirectory))
        .await
        .unwrap();
    let before = other.directory().bind_count();

    // New URL, empty password field: refused, no network call.
    let fields = e.fields(&[("urls", &other.url()), ("bind_password", "")]);
    e.post("/admin/ldap/test", fields.clone())
        .await
        .assert_status(400)
        .assert_contains(REENTER);
    e.post("/admin/ldap", fields)
        .await
        .assert_status(422)
        .assert_contains(REENTER);
    assert_eq!(other.directory().bind_count(), before);
    // Nothing was saved over the stored settings.
    assert_eq!(e.stored().await.unwrap().urls, vec![e.ldap.url()]);

    // New bind DN: refused too.
    let binds = e.ldap.directory().bind_count();
    let fields = e.fields(&[
        ("bind_dn", "cn=someone-else,dc=halo,dc=test"),
        ("bind_password", ""),
    ]);
    e.post("/admin/ldap/test", fields)
        .await
        .assert_status(400)
        .assert_contains(REENTER);
    assert_eq!(e.ldap.directory().bind_count(), binds);

    // A typed password works against the new server.
    let fields = e.fields(&[("urls", &other.url())]);
    e.post("/admin/ldap/test", fields.clone())
        .await
        .assert_status(200)
        .assert_contains("Connection test: passed");
    assert!(other.directory().bind_count() > before);
    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
    let stored = e.stored().await.unwrap();
    assert_eq!(stored.urls, vec![other.url()]);
    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
}

#[tokio::test]
async fn a_changed_target_saved_disabled_stores_an_empty_password() {
    let mut e = env().await;
    save_stored(&mut e).await;
    let fields = e.fields(&[
        ("urls", "ldap://127.0.0.1:1"),
        ("bind_password", ""),
        ("enabled", ""),
    ]);
    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
    let stored = e.stored().await.unwrap();
    assert!(!stored.enabled);
    assert_eq!(stored.bind_password, "");
}

#[tokio::test]
async fn directory_text_is_escaped_in_the_report() {
    let e0 = env().await;
    let mut e = e0;
    let fields = e.fields(&[("test_username", "<script>alert(1)</script>")]);
    let page = e.post("/admin/ldap/test", fields).await;
    page.assert_status(200);
    assert!(!page.body.contains("<script>alert"));
    page.assert_contains("&#60;script&#62;alert(1)&#60;/script&#62;");
}

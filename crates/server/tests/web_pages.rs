//! Web admin: the Devices, Vaults and Server settings pages, against the
//! in-process server.

mod common;

use common::browser::Browser;
use common::{client, sign_in};
use halo_server::admin;
use halo_server::store::ServerSettings;
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{Blob, CreateVaultRequest};
use uuid::Uuid;

async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(server);
    browser.sign_in(server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    (root, browser, csrf)
}

async fn status_with(server: &TestServer, access: &str) -> u16 {
    client()
        .get(server.api("/vaults"))
        .bearer_auth(access)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn devices_page_lists_and_revokes_devices() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;

    let page = browser.get("/admin/devices").await;
    page.assert_status(200)
        .assert_contains("<td>ada</td>")
        .assert_contains("<td>Test Mac</td>")
        .assert_contains("<td>macOS</td>")
        .assert_contains("<td>127.0.0.1</td>")
        .assert_contains("<td>2023-11-14 22:13 UTC</td>");
    let revoke = format!("/admin/devices/{}/revoke", session.device_id);
    assert!(page.body.contains(&format!("action=\"{revoke}\"")));

    // Without the CSRF token nothing happens.
    browser.post(&revoke, &[]).await.assert_status(403);
    assert_eq!(status_with(&server, &session.access).await, 200);

    let page = browser.submit(&revoke, &[("csrf", &csrf)]).await;
    page.assert_status(200)
        .assert_contains("Device revoked.")
        .assert_contains("<span class=\"muted\">Revoked 2023-11-14 22:13 UTC</span>");
    assert!(!page.body.contains(&format!("action=\"{revoke}\"")));
    assert_eq!(status_with(&server, &session.access).await, 401);

    browser
        .submit(
            &format!("/admin/devices/{}/revoke", Uuid::new_v4()),
            &[("csrf", &csrf)],
        )
        .await
        .assert_status(200)
        .assert_contains("No such device.");
}

#[tokio::test]
async fn vaults_are_deleted_only_by_typing_the_short_id() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;
    let id = Uuid::new_v4();
    let resp = client()
        .post(server.api("/vaults"))
        .bearer_auth(&session.access)
        .json(&CreateVaultRequest {
            id,
            genesis: Blob(Vec::new()),
            wrapped_vk: Blob(vec![1; 32]),
            wrapped_cak: Blob(Vec::new()),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let short = id.simple().to_string()[..8].to_string();

    let page = browser.get("/admin/vaults").await;
    page.assert_status(200)
        .assert_contains("<td>ada</td>")
        .assert_contains(&format!("<td><code>{short}</code></td>"))
        .assert_contains("<td>never</td>");
    let delete = format!("/admin/vaults/{id}/delete");
    browser
        .post(&delete, &[("confirm", &short)])
        .await
        .assert_status(403);
    browser
        .submit(&delete, &[("csrf", &csrf), ("confirm", "nope")])
        .await
        .assert_status(200)
        .assert_contains(&format!("Type the vault&#39;s id, {short}, to delete it."));
    assert_eq!(admin::list_vaults(&server.state).await.unwrap().len(), 1);

    let page = browser
        .submit(
            &delete,
            &[("csrf", &csrf), ("confirm", &short.to_uppercase())],
        )
        .await;
    page.assert_status(200)
        .assert_contains(&format!("Deleted vault {short}."))
        .assert_contains("No vaults yet.");
    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
    // The notice was a one-time flash: reloading doesn't show it again.
    let page = browser.get("/admin/vaults").await;
    assert!(!page.body.contains("Deleted vault"));
    browser
        .submit(&delete, &[("csrf", &csrf), ("confirm", &short)])
        .await
        .assert_status(200)
        .assert_contains("No such vault.");
}

#[tokio::test]
async fn session_settings_are_validated_and_saved() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    let page = browser.get("/admin/settings").await;
    page.assert_status(200);
    assert_eq!(page.field("access_ttl_minutes"), "60");
    assert_eq!(page.field("idle_limit_days"), "30");
    assert_eq!(page.field("passphrase_every_days"), "");

    for (ttl, idle, passphrase, error) in [
        (
            "4",
            "30",
            "",
            "The re-check interval must be between 5 minutes and 24 hours.",
        ),
        (
            "1441",
            "30",
            "",
            "The re-check interval must be between 5 minutes and 24 hours.",
        ),
        (
            "ten",
            "30",
            "",
            "The re-check interval must be a whole number of minutes.",
        ),
        (
            "60",
            "0",
            "",
            "The idle limit must be 1-3650 days or never.",
        ),
        (
            "60",
            "30",
            "366",
            "The passphrase interval must be 1-365 days or off.",
        ),
        (
            "60",
            "-1",
            "",
            "The idle limit must be a whole number of days, or empty.",
        ),
    ] {
        let page = browser
            .submit(
                "/admin/settings/sessions",
                &[
                    ("csrf", &csrf),
                    ("access_ttl_minutes", ttl),
                    ("idle_limit_days", idle),
                    ("passphrase_every_days", passphrase),
                ],
            )
            .await;
        page.assert_status(200).assert_contains(error);
        assert_eq!(page.field("access_ttl_minutes"), ttl, "typed value kept");
    }
    assert_eq!(
        admin::get_settings(&server.state).await.unwrap(),
        ServerSettings::default()
    );
    let fields = [
        ("access_ttl_minutes", "10"),
        ("idle_limit_days", ""),
        ("passphrase_every_days", "14"),
    ];
    browser
        .post("/admin/settings/sessions", &fields)
        .await
        .assert_status(403);

    let mut with_csrf = fields.to_vec();
    with_csrf.push(("csrf", &csrf));
    let page = browser.submit("/admin/settings/sessions", &with_csrf).await;
    page.assert_status(200).assert_contains("Saved.");
    assert_eq!(page.field("idle_limit_days"), "");
    assert_eq!(
        admin::get_settings(&server.state).await.unwrap(),
        ServerSettings {
            access_ttl_secs: 600,
            idle_limit_days: None,
            passphrase_every_days: Some(14),
        }
    );
    // The next token issued follows the new interval.
    let ada = server.add_user("ada", "password-2").await;
    let session = sign_in(&server, &ada).await;
    assert_eq!(session.expires_at, server.state.now() + 600);
    assert_eq!(session.settings.passphrase_every_days, Some(14));
}

#[tokio::test]
async fn back_up_now_writes_a_backup_and_shows_it() {
    let server = TestServer::start().await;
    let (_, mut browser, csrf) = signed_in_admin(&server).await;
    browser
        .get("/admin/settings")
        .await
        .assert_contains("No backup yet.")
        .assert_contains("every night at 03:00 server time; the newest 7 are kept");
    browser
        .post("/admin/settings/backup", &[])
        .await
        .assert_status(403);
    assert!(admin::last_backup(&server.state).await.unwrap().is_none());

    let page = browser
        .submit("/admin/settings/backup", &[("csrf", &csrf)])
        .await;
    page.assert_status(200)
        .assert_contains("Backed up ")
        .assert_contains("Last backup: <code>halo-");
    let info = admin::last_backup(&server.state).await.unwrap().unwrap();
    assert!(info.path.starts_with(server.data_dir().join("backups")));
}

#[tokio::test]
async fn a_disabled_or_demoted_admin_loses_the_admin_at_once() {
    let server = TestServer::start().await;
    let (_, mut root_browser, root_csrf) = signed_in_admin(&server).await;
    let ada = server.add_admin("ada", "password-2").await;
    let mut ada_browser = Browser::new(&server);
    ada_browser.sign_in(&server, &ada).await;
    ada_browser.get("/admin/devices").await.assert_status(200);

    root_browser
        .submit(
            &format!("/admin/users/{}/disable", ada.id),
            &[("csrf", &root_csrf)],
        )
        .await
        .assert_status(200);
    let page = ada_browser.get("/admin/devices").await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/signin");

    // Enabled again but demoted: signing in is refused.
    admin::set_disabled(&server.state, ada.id, false)
        .await
        .unwrap();
    admin::set_admin(&server.state, ada.id, false)
        .await
        .unwrap();

    let csrf = ada_browser.get("/admin/signin").await.field("csrf");
    let code = server.totp(&ada);
    ada_browser
        .post(
            "/admin/signin",
            &[
                ("csrf", &csrf),
                ("username", "ada"),
                ("password", "password-2"),
                ("code", &code),
            ],
        )
        .await
        .assert_status(403);
}

#[tokio::test]
async fn hostile_device_names_are_escaped() {
    let server = TestServer::start().await;
    let (_, mut browser, _) = signed_in_admin(&server).await;
    let ada = server.add_user("ada", "password-2").await;
    let mut request = common::sign_in_request(&server, &ada);
    request.device.name = "<script>alert(\"x\")</script>'".into();
    request.device.platform = "\"><img src=x>".into();
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&request)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let page = browser.get("/admin/devices").await;
    page.assert_status(200)
        .assert_contains("<td>&#60;script&#62;alert(&#34;x&#34;)&#60;/script&#62;&#39;</td>")
        .assert_contains("<td>&#34;&#62;&#60;img src=x&#62;</td>")
        .assert_contains("data-confirm=\"Sign out ada&#39;s &#60;script&#62;");
    assert!(!page.body.contains("<script>alert"));
    assert!(!page.body.contains("<img src=x>"));
}

#[tokio::test]
async fn every_admin_page_needs_a_session() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-2").await;
    let mut anonymous = Browser::new(&server);
    for path in [
        "/admin".to_string(),
        "/admin/users".to_string(),
        format!("/admin/users/{}/delete", ada.id),
        "/admin/devices".to_string(),
        "/admin/vaults".to_string(),
        "/admin/settings".to_string(),
    ] {
        let page = anonymous.get(&path).await;
        assert_eq!(page.status, 303, "{path}");
        assert_eq!(page.location(), "/admin/signin", "{path}");
    }
    // The public pages don't.
    for path in [
        "/admin/signin",
        "/admin/setup/done",
        "/invite/done?user=ada",
    ] {
        anonymous.get(path).await.assert_status(200);
    }
}

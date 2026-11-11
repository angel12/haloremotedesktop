//! Web admin: directory users (the Users page, Add directory user, Reset
//! TOTP, admin flags), the Group rules page and the vault page's "via
//! group" and rules, against the in-process server and the test directory.
//!
//! The directory's `dana` and `eli` are in `halo-ops` (eli through the
//! nested `ops-inner`).

mod common;

use common::browser::Browser;
use common::client;
use common::shared::{grant_keys, Account};
use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server::admin;
use halo_server::store::{self, DisabledBy};
use halo_server::testing::TestServer;
use halo_server_api::{DeviceInfo, SignInRequest, SignInResponse};
use halo_server_ldap::{Directory, LdapSettings, Preset, Provisioning};
use halo_vault_log::{EntryBody, Role, Rule, Scope};
use uuid::Uuid;

struct World {
    server: TestServer,
    dir: TestDir,
    _ldap: LdapTestServer,
    browser: Browser,
    csrf: String,
}

fn settings(ldap: &LdapTestServer, dir: &TestDir, provisioning: Provisioning) -> LdapSettings {
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = false;
    s.provisioning = provisioning;
    s
}

/// A server with the directory on and a signed-in local admin `root`.
async fn world(provisioning: Provisioning) -> World {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let s = settings(&ldap, &dir, provisioning);
    server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &s))
        .await
        .unwrap();
    server.state.reload_directory().await.unwrap();
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    World {
        server,
        dir,
        _ldap: ldap,
        browser,
        csrf,
    }
}

impl World {
    /// POSTs a form with the CSRF token and follows the redirect.
    async fn submit(&mut self, path: &str, fields: &[(&str, &str)]) -> common::browser::Page {
        let mut all = vec![("csrf", self.csrf.as_str())];
        all.extend_from_slice(fields);
        self.browser.submit(path, &all).await
    }

    async fn user(&self, name: &str) -> store::User {
        let name = name.to_string();
        self.server
            .state
            .db()
            .run(move |conn| {
                Ok::<_, halo_server::StoreError>(
                    store::list_users(conn)?
                        .into_iter()
                        .find(|u| u.username == name)
                        .unwrap(),
                )
            })
            .await
            .unwrap()
    }

    fn group(&self, name: &str) -> String {
        format!("cn={name},ou=groups,{}", self.dir.base_dn())
    }

    /// A directory user signs in (creating the account with automatic
    /// provisioning).
    async fn sign_in_directory(&self, name: &str, keys: bool) -> Account {
        let resp = client()
            .post(self.server.api("/auth/signin"))
            .json(&SignInRequest {
                username: name.into(),
                password: SEED_PASSWORD.into(),
                totp: String::new(),
                device: DeviceInfo {
                    name: "Test Mac".into(),
                    platform: "macOS".into(),
                },
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{name}: {:?}", resp.text().await);
        let session: SignInResponse = resp.json().await.unwrap();
        Account::adopt(&self.server, name, session, keys).await
    }
}

#[tokio::test]
async fn the_users_page_shows_the_source_and_directory_badges() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", false).await;
    let eli = w.sign_in_directory("eli", false).await;
    let fay = w.sign_in_directory("fay", false).await;
    w.server.add_user("ada", "password-1").await;
    w.server
        .state
        .db()
        .run(move |conn| {
            store::set_user_disabled(conn, eli.id(), true, DisabledBy::Directory)?;
            conn.execute(
                "UPDATE users SET directory_state = 'gone' WHERE id = ?1",
                [fay.id()],
            )?;
            conn.execute(
                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
                [dana.id()],
            )?;
            Ok::<_, halo_server::StoreError>(())
        })
        .await
        .unwrap();
    let page = w.browser.get("/admin/users").await;
    page.assert_status(200)
        .assert_contains("<th>Source</th>")
        .assert_contains("<td>LDAP</td>")
        .assert_contains("<td>Local</td>")
        .assert_contains("Admin from directory")
        .assert_contains("Disabled by directory")
        .assert_contains("Gone from directory")
        .assert_contains("/reset-totp");
    // A directory row has no invite action; the local one does.
    let dana_row = page
        .body
        .split("id=\"user-")
        .find(|r| r.contains(">dana<"))
        .unwrap();
    assert!(!dana_row.contains("/invite"));
    assert!(dana_row.contains("Make admin by hand"));
    assert!(page.body.contains("Re-issue invite"), "ada is local");
}

#[tokio::test]
async fn adding_a_directory_user_searches_and_creates_a_linked_user() {
    let mut w = world(Provisioning::AdminAdded).await;
    // The form is there; a search lists matches by prefix.
    let page = w.browser.get("/admin/users").await;
    page.assert_status(200)
        .assert_contains("Add a directory user");
    let page = w.browser.get("/admin/users?q=da").await;
    page.assert_status(200)
        .assert_contains("<td>dana</td>")
        .assert_contains("action=\"/admin/users/directory\"");
    assert!(!page.body.contains("<td>eli</td>"));
    let none = w.browser.get("/admin/users?q=zzz").await;
    none.assert_contains("No directory users start with that.");

    let page = w
        .submit("/admin/users/directory", &[("username", "dana")])
        .await;
    page.assert_contains("Added dana.");
    let dana = w.user("dana").await;
    assert_eq!(dana.source, halo_server_api::AccountSource::Ldap);
    assert!(!dana.disabled);
    let groups = w
        .server
        .state
        .db()
        .run(move |conn| store::user_groups(conn, dana.id))
        .await
        .unwrap();
    assert!(groups.iter().any(|g| g.contains("halo-ops")), "{groups:?}");

    // Now the search shows her as added, and adding again is refused.
    w.browser
        .get("/admin/users?q=da")
        .await
        .assert_contains("Already added");
    let page = w
        .submit("/admin/users/directory", &[("username", "dana")])
        .await;
    page.assert_contains("class=\"error\"");
    assert_eq!(
        admin::list_users(&w.server.state)
            .await
            .unwrap()
            .iter()
            .filter(|s| s.user.username == "dana")
            .count(),
        1
    );

    // Not in the directory.
    w.submit("/admin/users/directory", &[("username", "nobody")])
        .await
        .assert_contains("No such user in the directory.");
}

#[tokio::test]
async fn adding_refuses_a_username_clash() {
    let mut w = world(Provisioning::AdminAdded).await;
    w.server.add_user("eli", "password-1").await;
    w.browser
        .get("/admin/users?q=el")
        .await
        .assert_contains("Username taken");
    let page = w
        .submit("/admin/users/directory", &[("username", "eli")])
        .await;
    page.assert_contains("class=\"error\"");
    let eli = w.user("eli").await;
    assert_eq!(eli.source, halo_server_api::AccountSource::Local);
}

#[tokio::test]
async fn adding_is_only_for_admin_added_provisioning_with_the_directory_on() {
    let mut w = world(Provisioning::Automatic).await;
    let page = w.browser.get("/admin/users?q=da").await;
    assert!(!page.body.contains("Add a directory user"));
    let page = w
        .submit("/admin/users/directory", &[("username", "dana")])
        .await;
    page.assert_contains("class=\"error\"");
    assert_eq!(
        admin::list_users(&w.server.state).await.unwrap().len(),
        1,
        "only root"
    );

    // Directory off.
    w.server.state.set_directory(None);
    let page = w.browser.get("/admin/users").await;
    assert!(!page.body.contains("Add a directory user"));
}

#[tokio::test]
async fn a_directory_error_is_shown_as_a_message() {
    let mut w = world(Provisioning::AdminAdded).await;
    let mut broken = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    broken.enabled = true;
    broken.urls = vec!["ldap://127.0.0.1:1".into()];
    broken.allow_unencrypted = true;
    broken.bind_dn = w.dir.service_dn();
    broken.bind_password = SERVICE_PASSWORD.to_string();
    broken.user_base = format!("ou=people,{}", w.dir.base_dn());
    broken.provisioning = Provisioning::AdminAdded;
    w.server
        .state
        .set_directory(Some(Directory::new(broken).unwrap()));
    let page = w.browser.get("/admin/users?q=da").await;
    page.assert_status(200)
        .assert_contains("role=\"alert\"")
        .assert_contains("Can&#39;t reach the directory");
}

#[tokio::test]
async fn csrf_is_required_on_every_new_post() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", false).await;
    let paths = [
        "/admin/users/directory".to_string(),
        format!("/admin/users/{}/reset-totp", dana.id()),
        format!("/admin/rules/{}/{}/delete", Uuid::new_v4(), Uuid::new_v4()),
    ];
    for path in paths {
        let page = w.browser.post(&path, &[("username", "dana")]).await;
        assert_ne!(page.status, 303, "{path}");
        assert!(page.status.is_client_error(), "{path}: {}", page.status);
        let page = w
            .browser
            .post(&path, &[("csrf", "wrong"), ("username", "dana")])
            .await;
        assert!(page.status.is_client_error(), "{path}: {}", page.status);
    }
}

#[tokio::test]
async fn reset_totp_clears_the_secret_and_signs_the_user_out() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", false).await;
    let id = dana.id();
    w.server
        .state
        .db()
        .run(move |conn| store::set_totp_secret(conn, id, &[7u8; 20], Some(5)))
        .await
        .unwrap();
    assert!(w.user("dana").await.has_totp);
    assert_eq!(dana.get("/vaults").await.status(), 200);

    let page = w
        .submit(&format!("/admin/users/{id}/reset-totp"), &[])
        .await;
    page.assert_contains("Reset dana&#39;s authenticator.");
    assert!(!w.user("dana").await.has_totp);
    assert_eq!(dana.get("/vaults").await.status(), 401, "signed out");

    // The user page offers it for directory users.
    w.browser
        .get(&format!("/admin/users/{id}"))
        .await
        .assert_contains("Reset TOTP")
        .assert_contains("LDAP");
}

#[tokio::test]
async fn reset_totp_is_not_for_yourself_or_local_users() {
    let mut w = world(Provisioning::Automatic).await;
    let root = w.user("root").await;
    let page = w
        .submit(&format!("/admin/users/{}/reset-totp", root.id), &[])
        .await;
    page.assert_contains("You can&#39;t do that to your own account here");
    let ada = w.server.add_user("ada", "password-1").await;
    let ada = w.user(&ada.username).await;
    let page = w
        .submit(&format!("/admin/users/{}/reset-totp", ada.id), &[])
        .await;
    page.assert_contains("class=\"error\"");
}

#[tokio::test]
async fn making_a_directory_admin_admin_by_hand_clears_admin_from_directory() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", false).await;
    let id = dana.id();
    w.server
        .state
        .db()
        .run(move |conn| {
            conn.execute(
                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
                [id],
            )?;
            Ok::<_, halo_server::StoreError>(())
        })
        .await
        .unwrap();
    assert!(w.user("dana").await.admin_from_directory);
    w.browser
        .get(&format!("/admin/users/{id}"))
        .await
        .assert_contains("Admin from directory")
        .assert_contains("Make admin by hand");

    w.submit(&format!("/admin/users/{id}/make-admin"), &[])
        .await;
    let dana = w.user("dana").await;
    assert!(dana.is_admin);
    assert!(!dana.admin_from_directory);

    // Remove admin works; the last-admin rule still holds.
    w.submit(&format!("/admin/users/{id}/remove-admin"), &[])
        .await;
    assert!(!w.user("dana").await.is_admin);
    let root = w.user("root").await;
    let page = w
        .submit(&format!("/admin/users/{}/remove-admin", root.id), &[])
        .await;
    page.assert_contains("class=\"error\"");
    assert!(w.user("root").await.is_admin);
}

#[tokio::test]
async fn an_admins_disable_of_a_directory_user_is_recorded_as_the_admins() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", false).await;
    let id = dana.id();
    w.submit(&format!("/admin/users/{id}/disable"), &[]).await;
    let user = w.user("dana").await;
    assert!(user.disabled);
    assert_eq!(user.disabled_by, Some(DisabledBy::Admin));
    w.submit(&format!("/admin/users/{id}/enable"), &[]).await;
    assert!(!w.user("dana").await.disabled);
}

// ---- Group rules

struct Vault {
    ada: Account,
    id: Uuid,
}

async fn vault_with_rule(w: &World, rule_n: u128, group: &str, role: Role, scope: Scope) -> Vault {
    let ada = Account::new(&w.server, "ada").await;
    let id = Uuid::new_v4();
    ada.create_vault(&w.server, id).await;
    let rule = Rule {
        id: Uuid::from_u128(rule_n),
        group_dn: w.group(group),
        group_name: group.into(),
        role,
        scope,
    };
    ada.append_ok(id, EntryBody::RuleAdd { rule }, None).await;
    Vault { ada, id }
}

async fn fulfil(v: &Vault, user: &Account, role: Role, rule_n: u128) {
    let mut body = v.ada.add_body(v.id, user, role, Scope::All);
    if let EntryBody::Add { via_rules, .. } = &mut body {
        *via_rules = vec![Uuid::from_u128(rule_n)];
    }
    let resp = v
        .ada
        .append(v.id, body, Some(grant_keys(user.id(), true, &[])))
        .await;
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn the_rules_page_lists_rules_and_the_vault_page_shows_via_groups() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", true).await;
    let _eli = w.sign_in_directory("eli", true).await;
    let v = vault_with_rule(&w, 1, "halo-ops", Role::Editor, Scope::All).await;
    fulfil(&v, &dana, Role::Editor, 1).await;
    let short = &v.id.to_string()[..8];

    let page = w.browser.get("/admin/rules").await;
    page.assert_status(200)
        .assert_contains(">Group rules</a>")
        .assert_contains(short)
        .assert_contains("<td>ada</td>")
        .assert_contains("<td>halo-ops<br>")
        .assert_contains("ou=groups")
        .assert_contains("<td>Editor</td>")
        .assert_contains("<td>All</td>")
        .assert_contains("<td>2</td>")
        .assert_contains("<td>dana</td>")
        .assert_contains("/delete");
    assert!(page.headers.get("cache-control").is_some());

    let page = w.browser.get(&format!("/admin/vaults/{}", v.id)).await;
    page.assert_status(200)
        .assert_contains("via halo-ops")
        .assert_contains("<h2>Group rules</h2>");
    // Ada is a manual member: no "via" under her name.
    let ada_row = page
        .body
        .split("id=\"member-")
        .find(|r| r.contains(">ada"))
        .unwrap();
    assert!(!ada_row.contains("via "));
}

#[tokio::test]
async fn deleting_a_rule_cuts_off_its_members_and_marks_it_removed() {
    let mut w = world(Provisioning::Automatic).await;
    let dana = w.sign_in_directory("dana", true).await;
    let v = vault_with_rule(&w, 1, "halo-ops", Role::Editor, Scope::All).await;
    fulfil(&v, &dana, Role::Editor, 1).await;
    assert_eq!(dana.vaults().await.vaults.len(), 1);

    let path = format!("/admin/rules/{}/{}/delete", v.id, Uuid::from_u128(1));
    let page = w.submit(&path, &[]).await;
    page.assert_status(200)
        .assert_contains("Deleted the rule in vault")
        .assert_contains("Removed by an admin, waiting for a Manager");
    assert!(!page.body.contains("/delete\""), "no more Delete button");
    assert_eq!(dana.vaults().await.vaults.len(), 0, "cut off at once");
    assert!(v.ada.members(v.id).await.rotation_due);

    let page = w.browser.get(&format!("/admin/vaults/{}", v.id)).await;
    page.assert_contains("Removed by an admin, waiting for a Manager");

    // Again, and for nothing at all: a message, not a failure.
    let page = w.submit(&path, &[]).await;
    page.assert_contains("no such rule, or it was already deleted");
    let page = w
        .submit(&format!("/admin/rules/{}/not-an-id/delete", v.id), &[])
        .await;
    page.assert_contains("class=\"error\"");
}

#[tokio::test]
async fn the_rules_page_is_empty_without_rules_and_needs_a_session() {
    let mut w = world(Provisioning::Automatic).await;
    w.browser
        .get("/admin/rules")
        .await
        .assert_status(200)
        .assert_contains("No group rules.");
    let mut anon = Browser::new(&w.server);
    assert_ne!(anon.get("/admin/rules").await.status, 200);
}

// ---- The directory's admin group is authoritative

#[tokio::test]
async fn a_directory_admin_cant_be_demoted_until_made_admin_by_hand() {
    let mut w = world(Provisioning::Automatic).await;
    let admin_group = w.group("halo-admins");
    let mut s = store_settings(&w).await;
    s.admin_group = Some(admin_group.clone());
    w.server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &s))
        .await
        .unwrap();
    w.server.state.reload_directory().await.unwrap();
    w.sign_in_directory("dana", false).await;
    let dana_dn = w.dir.user("dana").unwrap().dn;
    w.dir.add_member("halo-admins", &dana_dn);
    sync(&w).await;
    let dana = w.user("dana").await;
    assert!(dana.is_admin && dana.admin_from_directory);

    // The pages say so and offer no Remove admin for her.
    let page = w.browser.get("/admin/users").await;
    let row = page
        .body
        .split("id=\"user-")
        .find(|r| r.contains(">dana<"))
        .unwrap();
    assert!(!row.contains("/remove-admin"));
    assert!(row.contains("Admin from cn=halo-admins"));
    assert!(row.contains("remove them from that group to remove admin"));
    let page = w.browser.get(&format!("/admin/users/{}", dana.id)).await;
    assert!(!page.body.contains("/remove-admin"));
    page.assert_contains("remove them from that group to remove admin");

    // Server side too.
    let page = w
        .submit(&format!("/admin/users/{}/remove-admin", dana.id), &[])
        .await;
    page.assert_contains("remove them from that group to remove admin");
    assert!(w.user("dana").await.is_admin);
    assert!(admin::set_admin(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        dana.id,
        false
    )
    .await
    .is_err());

    // By hand: the directory stops managing it.
    w.submit(&format!("/admin/users/{}/make-admin", dana.id), &[])
        .await;
    assert!(!w.user("dana").await.admin_from_directory);
    w.dir.remove_member("halo-admins", &dana_dn);
    sync(&w).await;
    assert!(
        w.user("dana").await.is_admin,
        "leaving the group keeps admin"
    );
    w.submit(&format!("/admin/users/{}/remove-admin", dana.id), &[])
        .await;
    assert!(!w.user("dana").await.is_admin);
}

async fn store_settings(w: &World) -> LdapSettings {
    w.server
        .state
        .db()
        .run(|conn| store::get_ldap_settings(conn))
        .await
        .unwrap()
        .unwrap()
}

async fn sync(w: &World) {
    halo_server::directory_sync::run_once(&w.server.state, false)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_search_prefix_is_capped_at_64_characters() {
    let mut w = world(Provisioning::AdminAdded).await;
    let long = "d".repeat(100);
    let page = w.browser.get(&format!("/admin/users?q={long}")).await;
    page.assert_status(200);
    assert!(page.body.contains(&format!("value=\"{}\"", "d".repeat(64))));
    assert!(!page.body.contains(&"d".repeat(65)));
}

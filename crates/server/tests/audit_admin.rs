//! Audit events for web admin actions (spec §6.2), through the browser.

mod common;

use common::browser::Browser;
use common::shared::Account;
use common::sign_in;
use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
use halo_server::audit::AuditActor;
use halo_server::store;
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::testing::{TestServer, TestUser};
use halo_server_ldap::{LdapSettings, Preset};
use halo_vault_log::{EntryBody, Role, Rule, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

struct Env {
    server: TestServer,
    root: TestUser,
    browser: Browser,
    csrf: String,
}

async fn env() -> Env {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    Env {
        server,
        root,
        browser,
        csrf,
    }
}

impl Env {
    /// POSTs `path` with the CSRF token plus `fields`, expecting a redirect.
    async fn act(&mut self, path: &str, fields: &[(&str, &str)]) {
        let mut all = vec![("csrf", self.csrf.as_str())];
        all.extend_from_slice(fields);
        let page = self.browser.post(path, &all).await;
        assert_eq!(page.status, 303, "{path}: {}", page.body);
    }

    async fn rows(&self) -> Vec<AuditRow> {
        let mut rows = self
            .server
            .state
            .db()
            .run(|conn| audit_store::query(conn, &AuditFilter::default(), None, 10_000))
            .await
            .unwrap();
        rows.reverse();
        rows
    }

    /// The one row named `event`, whose actor is root at 127.0.0.1.
    async fn one(&self, event: &str) -> AuditRow {
        let rows = self.rows().await;
        let found: Vec<_> = rows.into_iter().filter(|r| r.event == event).collect();
        assert_eq!(found.len(), 1, "{event}: {found:?}");
        let row = found.into_iter().next().unwrap();
        self.assert_admin(&row);
        row
    }

    fn assert_admin(&self, row: &AuditRow) {
        assert_eq!(row.actor_kind, "admin", "{row:?}");
        assert_eq!(row.actor_id, Some(self.root.id));
        assert_eq!(row.actor_name.as_deref(), Some("root"));
        assert_eq!(row.ip.as_deref(), Some("127.0.0.1"));
    }

    async fn count(&self, event: &str) -> usize {
        self.rows()
            .await
            .iter()
            .filter(|r| r.event == event)
            .count()
    }

    async fn assert_chain(&self, secrets: &[&str]) {
        for row in self.rows().await {
            let text = format!("{row:?}");
            for secret in secrets {
                assert!(!text.contains(secret), "{secret} leaked into {text}");
            }
        }
        let verdict = self
            .server
            .state
            .db()
            .run(|conn| audit_store::verify(conn))
            .await
            .unwrap();
        assert!(
            matches!(verdict, Verification::Intact { .. }),
            "{verdict:?}"
        );
    }

    async fn user_id(&self, name: &str) -> Uuid {
        let name = name.to_string();
        self.server
            .state
            .db()
            .run(move |conn| store::find_user_by_name(conn, &name))
            .await
            .unwrap()
            .unwrap()
            .id
    }
}

fn details(row: &AuditRow) -> Value {
    serde_json::from_str(&row.details).unwrap()
}

#[tokio::test]
async fn adding_a_user_writes_created_and_invite_issued() {
    let mut e = env().await;
    e.act("/admin/users", &[("username", "ada"), ("admin", "on")])
        .await;
    let ada = e.user_id("ada").await;
    let created = e.one("user.created").await;
    assert_eq!(created.target_kind.as_deref(), Some("user"));
    assert_eq!(created.target_id, Some(ada));
    assert_eq!(created.target_name.as_deref(), Some("ada"));
    assert_eq!(details(&created), json!({ "is_admin": true }));
    let invited = e.one("user.invite_issued").await;
    assert_eq!(invited.target_id, Some(ada));
    assert_eq!(invited.target_name.as_deref(), Some("ada"));
    let page = e.browser.get("/admin/users").await;
    let at = page.body.find("/invite/").unwrap() + "/invite/".len();
    let token = page.body[at..at + page.body[at..].find('"').unwrap()].to_string();
    e.assert_chain(&[&token]).await;
}

#[tokio::test]
async fn reissuing_an_invite_writes_invite_issued() {
    let mut e = env().await;
    let ada = e.server.add_user("ada", "password-1").await;
    e.act(&format!("/admin/users/{}/invite", ada.id), &[]).await;
    let row = e.one("user.invite_issued").await;
    assert_eq!(row.target_id, Some(ada.id));
    assert_eq!(details(&row), json!({ "reissued": true }));
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn disable_enable_and_admin_changes_write_their_events() {
    let mut e = env().await;
    let ada = e.server.add_user("ada", "password-1").await;
    let base = format!("/admin/users/{}", ada.id);
    for (action, event) in [
        ("disable", "user.disabled"),
        ("enable", "user.enabled"),
        ("make-admin", "user.admin_granted"),
        ("remove-admin", "user.admin_revoked"),
    ] {
        e.act(&format!("{base}/{action}"), &[]).await;
        let row = e.one(event).await;
        assert_eq!(row.target_kind.as_deref(), Some("user"), "{event}");
        assert_eq!(row.target_id, Some(ada.id), "{event}");
        assert_eq!(row.target_name.as_deref(), Some("ada"), "{event}");
    }
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn signing_a_user_out_writes_devices_signed_out() {
    let mut e = env().await;
    let ada = e.server.add_user("ada", "password-1").await;
    sign_in(&e.server, &ada).await;
    e.act(&format!("/admin/users/{}/sign-out", ada.id), &[])
        .await;
    let row = e.one("user.devices_signed_out").await;
    assert_eq!(row.target_id, Some(ada.id));
    assert_eq!(details(&row), json!({ "devices": 1 }));
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn resetting_a_directory_users_totp_writes_totp_reset() {
    let mut e = env().await;
    let dana = e
        .server
        .state
        .db()
        .run(|conn| store::create_directory_user(conn, "dana", "guid-1", "cn=dana", 0))
        .await
        .unwrap();
    e.act(&format!("/admin/users/{}/reset-totp", dana.id), &[])
        .await;
    let row = e.one("user.totp_reset").await;
    assert_eq!(row.target_id, Some(dana.id));
    assert_eq!(row.target_name.as_deref(), Some("dana"));
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn deleting_a_user_writes_user_deleted() {
    let mut e = env().await;
    let ada = e.server.add_user("ada", "password-1").await;
    e.act(&format!("/admin/users/{}/delete", ada.id), &[]).await;
    let row = e.one("user.deleted").await;
    assert_eq!(row.target_id, Some(ada.id));
    assert_eq!(row.target_name.as_deref(), Some("ada"));
    assert_eq!(details(&row), json!({ "vaults": "keep" }));
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn revoking_a_device_writes_device_revoked_by_admin() {
    let mut e = env().await;
    let ada = e.server.add_user("ada", "password-1").await;
    let session = sign_in(&e.server, &ada).await;
    e.act(&format!("/admin/devices/{}/revoke", session.device_id), &[])
        .await;
    let row = e.one("device.revoked").await;
    assert_eq!(row.target_kind.as_deref(), Some("user"));
    assert_eq!(row.target_id, Some(ada.id));
    assert_eq!(row.target_name.as_deref(), Some("ada"));
    let d = details(&row);
    assert_eq!(d["by"], "admin");
    assert_eq!(d["device_id"], session.device_id.to_string());
    assert_eq!(d["device_name"], "Test Mac");
    e.assert_chain(&[&session.refresh, &session.access]).await;
}

#[tokio::test]
async fn removing_a_member_and_deleting_a_vault_write_their_events() {
    let mut e = env().await;
    let ada = Account::new(&e.server, "ada").await;
    let bob = Account::new(&e.server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&e.server, vault).await;
    let body = ada.add_body(vault, &bob, Role::Editor, Scope::None);
    let grant = common::shared::grant_keys(bob.id(), false, &[]);
    ada.append_ok(vault, body, Some(grant)).await;

    e.act(
        &format!("/admin/vaults/{vault}/members/{}/remove", bob.id()),
        &[],
    )
    .await;
    let removed = e.one("member.removed_by_admin").await;
    assert_eq!(removed.vault_id, Some(vault));
    assert_eq!(removed.target_kind.as_deref(), Some("user"));
    assert_eq!(removed.target_id, Some(bob.id()));
    assert_eq!(removed.target_name.as_deref(), Some("bob"));

    let short = vault.simple().to_string()[..8].to_string();
    e.act(
        &format!("/admin/vaults/{vault}/delete"),
        &[("confirm", &short)],
    )
    .await;
    let deleted = e.one("vault.deleted_by_admin").await;
    assert_eq!(deleted.vault_id, Some(vault));
    assert_eq!(deleted.target_kind.as_deref(), Some("vault"));
    assert_eq!(deleted.target_id, Some(vault));
    e.assert_chain(&[]).await;
}

fn ldap_settings(ldap: &LdapTestServer, dir: &TestDir) -> LdapSettings {
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = false;
    s
}

#[tokio::test]
async fn deleting_a_rule_writes_rule_deleted_by_admin() {
    let mut e = env().await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let settings = ldap_settings(&ldap, &dir);
    e.server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &settings))
        .await
        .unwrap();
    e.server.state.reload_directory().await.unwrap();
    let ada = Account::new(&e.server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&e.server, vault).await;
    let rule = Rule {
        id: Uuid::from_u128(1),
        group_dn: format!("cn=halo-ops,ou=groups,{}", dir.base_dn()),
        group_name: "halo-ops".into(),
        role: Role::Viewer,
        scope: Scope::None,
    };
    ada.append_ok(vault, EntryBody::RuleAdd { rule }, None)
        .await;

    e.act(
        &format!("/admin/rules/{vault}/{}/delete", Uuid::from_u128(1)),
        &[],
    )
    .await;
    let row = e.one("rule.deleted_by_admin").await;
    assert_eq!(row.vault_id, Some(vault));
    assert_eq!(
        details(&row),
        json!({ "rule_id": Uuid::from_u128(1).to_string() })
    );
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn backing_up_writes_backup_requested() {
    let mut e = env().await;
    e.act("/admin/settings/backup", &[]).await;
    e.one("backup.requested").await;
    e.assert_chain(&[]).await;
}

#[tokio::test]
async fn saving_settings_writes_one_event_with_exactly_the_changed_keys() {
    let mut e = env().await;
    // The defaults, as the form shows them: nothing changes, nothing is written.
    let same = [
        ("access_ttl_minutes", "60"),
        ("idle_limit_days", "30"),
        ("passphrase_every_days", ""),
        ("directory_sync_minutes", "60"),
    ];
    e.act("/admin/settings/sessions", &same).await;
    assert_eq!(e.count("settings.changed").await, 0);

    e.act(
        "/admin/settings/sessions",
        &[
            ("access_ttl_minutes", "30"),
            ("idle_limit_days", ""),
            ("passphrase_every_days", "14"),
            ("directory_sync_minutes", "60"),
        ],
    )
    .await;
    let row = e.one("settings.changed").await;
    assert_eq!(
        details(&row),
        json!({ "changes": {
            "access_ttl_secs": { "old": 3600, "new": 1800 },
            "idle_limit_days": { "old": 30, "new": null },
            "passphrase_every_days": { "old": null, "new": 14 },
        }})
    );
    // Saving the same values again writes nothing more.
    e.act(
        "/admin/settings/sessions",
        &[
            ("access_ttl_minutes", "30"),
            ("idle_limit_days", ""),
            ("passphrase_every_days", "14"),
            ("directory_sync_minutes", "60"),
        ],
    )
    .await;
    assert_eq!(e.count("settings.changed").await, 1);
    let stored = e
        .server
        .state
        .db()
        .run(|conn| store::get_settings(conn))
        .await
        .unwrap();
    assert_eq!(stored.access_ttl_secs, 1800);
    e.assert_chain(&[]).await;
}

struct Ldap {
    e: Env,
    ldap: LdapTestServer,
    dir: TestDir,
}

impl Ldap {
    async fn new() -> Ldap {
        let e = env().await;
        let dir = TestDir::seeded(Profile::ActiveDirectory);
        let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
        Ldap { e, ldap, dir }
    }

    fn fields(&self, tweak: &[(&str, &str)]) -> Vec<(String, String)> {
        let base = self.dir.base_dn();
        let mut fields: Vec<(String, String)> = [
            ("enabled", "on".to_string()),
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

    async fn post(&mut self, path: &str, tweak: &[(&str, &str)]) -> common::browser::Page {
        let mut fields = self.fields(tweak);
        fields.push(("csrf".into(), self.e.csrf.clone()));
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        self.e.browser.post(path, &refs).await
    }
}

#[tokio::test]
async fn ldap_settings_changes_never_show_the_bind_password() {
    let mut l = Ldap::new().await;
    l.post("/admin/ldap", &[]).await.assert_status(303);
    let first = l.e.one("settings.changed").await;
    let changes = &details(&first)["changes"];
    assert_eq!(changes["bind_password"], "changed");
    assert_eq!(changes["bind_dn"]["old"], Value::Null);
    assert_eq!(changes["enabled"], json!({ "old": null, "new": true }));
    assert!(changes.get("urls").is_some());

    // Unchanged (an empty password field keeps the stored one): nothing new.
    l.post("/admin/ldap", &[("bind_password", "")])
        .await
        .assert_status(303);
    assert_eq!(l.e.count("settings.changed").await, 1);

    // Off, with a new password and one other change.
    l.post(
        "/admin/ldap",
        &[
            ("enabled", ""),
            ("require_totp", ""),
            ("bind_password", "other-secret"),
        ],
    )
    .await
    .assert_status(303);
    let rows = l.e.rows().await;
    let second = rows
        .iter()
        .filter(|r| r.event == "settings.changed")
        .nth(1)
        .unwrap();
    assert_eq!(
        details(second),
        json!({ "changes": {
            "enabled": { "old": true, "new": false },
            "require_totp": { "old": true, "new": false },
            "bind_password": "changed",
        }})
    );
    l.e.assert_chain(&[SERVICE_PASSWORD, "other-secret"]).await;
}

#[tokio::test]
async fn ldap_test_sync_and_brake_actions_write_events() {
    let mut l = Ldap::new().await;
    l.post("/admin/ldap/test", &[]).await.assert_status(200);
    let tested = l.e.one("ldap.tested").await;
    assert_eq!(details(&tested), json!({ "passed": true }));

    l.e.act("/admin/ldap/sync", &[]).await;
    l.e.one("ldap.sync_requested").await;
    l.e.act("/admin/ldap/sync/apply", &[]).await;
    l.e.one("ldap.brake_applied").await;
    l.e.act("/admin/ldap/sync/keep", &[]).await;
    l.e.one("ldap.brake_kept").await;
    l.e.assert_chain(&[SERVICE_PASSWORD]).await;
}

#[tokio::test]
async fn reset_admin_writes_server_reset_admin_with_the_cli_actor() {
    let e = env().await;
    halo_server::admin::reset_admin_link(&e.server.state, &AuditActor::cli(), "root")
        .await
        .unwrap();
    let rows = e.rows().await;
    let row = rows
        .iter()
        .find(|r| r.event == "server.reset_admin")
        .unwrap();
    assert_eq!(row.actor_kind, "cli");
    assert_eq!(row.actor_id, None);
    assert_eq!(row.target_id, Some(e.root.id));
    assert_eq!(row.target_name.as_deref(), Some("root"));
    e.assert_chain(&[]).await;
}

//! Audit events for vaults, the membership log, rotations, the directory
//! and the server's own files (spec §6.2).

mod common;

use common::client;
use common::shared::{grant_keys, Account};
use common::sign_entry;
use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::directory_sync::{self, RunResult};
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::store::{self, ServerSettings, SyncOutcome};
use halo_server::testing::TestServer;
use halo_server::{backup, DataDir, Db};
use halo_server_api::{
    Blob, CommitRotationRequest, DeviceInfo, SignInRequest, SignInResponse, StartRotationRequest,
    StartRotationResponse,
};
use halo_server_ldap::{LdapSettings, Preset};
use halo_vault_log::{EntryBody, Role, Rule, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

async fn rows_of(db: &Db) -> Vec<AuditRow> {
    let mut rows = db
        .run(|conn| audit_store::query(conn, &AuditFilter::default(), None, 10_000))
        .await
        .unwrap();
    rows.reverse();
    rows
}

async fn rows(server: &TestServer) -> Vec<AuditRow> {
    rows_of(server.state.db()).await
}

/// The rows named `event`, oldest first.
async fn named(server: &TestServer, event: &str) -> Vec<AuditRow> {
    rows(server)
        .await
        .into_iter()
        .filter(|r| r.event == event)
        .collect()
}

/// The one row named `event`.
async fn one(server: &TestServer, event: &str) -> AuditRow {
    let found = named(server, event).await;
    assert_eq!(found.len(), 1, "{event}: {found:?}");
    found.into_iter().next().unwrap()
}

fn details(row: &AuditRow) -> Value {
    serde_json::from_str(&row.details).unwrap()
}

async fn assert_intact(server: &TestServer) {
    let verdict = server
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

/// The row was written by `who` over the API: their id, name and device, from
/// 127.0.0.1.
fn assert_user_actor(row: &AuditRow, who: &Account) {
    assert_eq!(row.actor_kind, "user", "{row:?}");
    assert_eq!(row.actor_id, Some(who.id()), "{row:?}");
    assert_eq!(row.actor_name.as_deref(), Some(who.name.as_str()));
    assert_eq!(row.ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(row.device_id, Some(who.session.device_id));
}

// ---- Vaults and the membership log

#[tokio::test]
async fn creating_and_deleting_a_vault_are_audited() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;

    let created = one(&server, "vault.created").await;
    assert_user_actor(&created, &ada);
    assert_eq!(created.vault_id, Some(vault));
    assert_eq!(created.target_kind.as_deref(), Some("vault"));
    assert_eq!(created.target_id, Some(vault));
    // The genesis is covered by vault.created.
    assert!(named(&server, "member.added").await.is_empty());

    let resp = client()
        .delete(server.api(&format!("/vaults/{vault}")))
        .bearer_auth(&ada.session.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    let deleted = one(&server, "vault.deleted").await;
    assert_user_actor(&deleted, &ada);
    assert_eq!(deleted.vault_id, Some(vault));
    assert_intact(&server).await;
}

#[tokio::test]
async fn log_entries_write_one_event_each() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bea = Account::new(&server, "bea").await;
    let cy = Account::new(&server, "cy").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;

    // add
    ada.append_ok(
        vault,
        ada.add_body(vault, &bea, Role::Viewer, Scope::All),
        Some(grant_keys(bea.id(), true, &[])),
    )
    .await;
    let added = one(&server, "member.added").await;
    assert_user_actor(&added, &ada);
    assert_eq!(added.vault_id, Some(vault));
    assert_eq!(added.target_kind.as_deref(), Some("user"));
    assert_eq!(added.target_id, Some(bea.id()));
    assert_eq!(added.target_name.as_deref(), Some("bea"));
    assert_eq!(
        details(&added),
        json!({"role": "viewer", "scope": "all", "seq": 1, "via_rules": 0})
    );

    // change: to Editor with two credentials
    let (c1, c2) = (Uuid::new_v4(), Uuid::new_v4());
    let mut ids = vec![c1, c2];
    ids.sort();
    ada.append_ok(
        vault,
        Account::change_body(vault, bea.id(), Role::Editor, Scope::Selected(ids.clone())),
        Some(grant_keys(bea.id(), false, &ids)),
    )
    .await;
    let changed = one(&server, "member.changed").await;
    assert_user_actor(&changed, &ada);
    assert_eq!(changed.target_id, Some(bea.id()));
    assert_eq!(
        details(&changed),
        json!({"role": "editor", "scope": {"selected": 2}, "seq": 2, "via_rules": 0})
    );

    // leave: cy joins, then leaves
    ada.append_ok(
        vault,
        ada.add_body(vault, &cy, Role::Viewer, Scope::All),
        Some(grant_keys(cy.id(), true, &[])),
    )
    .await;
    assert_eq!(cy.leave(vault).await.status(), 204);
    let left = one(&server, "member.left").await;
    assert_user_actor(&left, &cy);
    assert_eq!(left.target_id, Some(cy.id()));
    assert_eq!(left.target_name.as_deref(), Some("cy"));
    assert_eq!(details(&left), json!({"seq": 4}));

    // remove: ada removes bea
    ada.append_ok(vault, EntryBody::Remove { user: bea.id() }, None)
        .await;
    let removed = one(&server, "member.removed").await;
    assert_user_actor(&removed, &ada);
    assert_eq!(removed.target_id, Some(bea.id()));
    assert_eq!(details(&removed), json!({"seq": 5}));

    assert_eq!(named(&server, "member.added").await.len(), 2);
    assert_intact(&server).await;
}

#[tokio::test]
async fn rule_entries_are_audited() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    let rule = Rule {
        id: Uuid::from_u128(7),
        group_dn: "cn=ops,dc=example".into(),
        group_name: "ops".into(),
        role: Role::Editor,
        scope: Scope::All,
    };
    ada.append_ok(vault, EntryBody::RuleAdd { rule }, None)
        .await;
    let added = one(&server, "rule.added").await;
    assert_user_actor(&added, &ada);
    assert_eq!(added.vault_id, Some(vault));
    assert_eq!(added.target_kind.as_deref(), Some("rule"));
    assert_eq!(added.target_id, Some(Uuid::from_u128(7)));
    assert_eq!(added.target_name.as_deref(), Some("ops"));
    assert_eq!(
        details(&added),
        json!({"role": "editor", "scope": "all", "seq": 1})
    );

    ada.append_ok(
        vault,
        EntryBody::RuleRemove {
            rule_id: Uuid::from_u128(7),
        },
        None,
    )
    .await;
    let removed = one(&server, "rule.removed").await;
    assert_user_actor(&removed, &ada);
    assert_eq!(removed.target_id, Some(Uuid::from_u128(7)));
    assert_eq!(details(&removed), json!({"seq": 2}));
    assert_intact(&server).await;
}

// ---- Rotations

async fn start_rotation(who: &Account, vault: Uuid, new_key_id: u32, base_seq: u64) -> Uuid {
    let resp = who
        .post(
            &format!("/vaults/{vault}/rotations"),
            &StartRotationRequest {
                new_key_id,
                base_seq,
            },
        )
        .await;
    assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
    resp.json::<StartRotationResponse>()
        .await
        .unwrap()
        .rotation_id
}

#[tokio::test]
async fn rotations_are_audited_when_started_committed_and_abandoned() {
    let server = TestServer::start().await;
    admin::set_settings(
        &server.state,
        &AuditActor::system(),
        ServerSettings {
            access_ttl_secs: 86_400,
            ..ServerSettings::default()
        },
    )
    .await
    .unwrap();
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;

    // Start and commit key 2.
    let first = start_rotation(&ada, vault, 2, 0).await;
    let started = one(&server, "rotation.started").await;
    assert_user_actor(&started, &ada);
    assert_eq!(started.vault_id, Some(vault));
    assert_eq!(
        details(&started),
        json!({"key_id": 2, "rotation_id": first.to_string()})
    );
    let state = ada.state(vault).await;
    let entry = sign_entry(
        &ada.keys,
        state.next_entry(
            ada.id(),
            1_700_000_200,
            EntryBody::Rotate {
                key_id: 2,
                vk_commit: [21; 32],
                cak_key_id: 3,
                cak_commit: [22; 32],
                members: Vec::new(),
            },
        ),
    );
    let resp = ada
        .post(
            &format!("/vaults/{vault}/rotations/{first}/commit"),
            &CommitRotationRequest {
                escrow: None,
                entries: vec![Blob(entry.to_bytes().to_vec())],
                grants: vec![grant_keys(ada.id(), true, &[])],
            },
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let committed = one(&server, "rotation.committed").await;
    assert_user_actor(&committed, &ada);
    assert_eq!(
        details(&committed),
        json!({"key_id": 2, "rotation_id": first.to_string()})
    );
    // The rotate entry itself writes no member event.
    assert!(named(&server, "member.added").await.is_empty());

    // Start key 3 and abandon it explicitly.
    let state = ada.state(vault).await;
    let second = start_rotation(&ada, vault, 3, state.head_seq).await;
    let resp = client()
        .delete(server.api(&format!("/vaults/{vault}/rotations/{second}")))
        .bearer_auth(&ada.session.access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    let abandoned = one(&server, "rotation.abandoned").await;
    assert_user_actor(&abandoned, &ada);
    assert_eq!(
        details(&abandoned),
        json!({"key_id": 3, "rotation_id": second.to_string()})
    );

    // Start again, leave it idle for an hour: the next start abandons it
    // lazily, as the system.
    let third = start_rotation(&ada, vault, 3, state.head_seq).await;
    server.clock.advance(3600);
    let fourth = start_rotation(&ada, vault, 3, state.head_seq).await;
    assert_ne!(third, fourth);
    let all = named(&server, "rotation.abandoned").await;
    assert_eq!(all.len(), 2, "{all:?}");
    let lazy = &all[1];
    assert_eq!(lazy.actor_kind, "system");
    assert_eq!(lazy.actor_id, None);
    assert_eq!(lazy.vault_id, Some(vault));
    assert_eq!(
        details(lazy),
        json!({"key_id": 3, "reason": "idle", "rotation_id": third.to_string()})
    );
    assert_eq!(named(&server, "rotation.started").await.len(), 4);
    assert_intact(&server).await;
}

// ---- The directory

struct Directory {
    server: TestServer,
    dir: TestDir,
    _ldap: LdapTestServer,
}

async fn directory(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Directory {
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
    server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &s))
        .await
        .unwrap();
    server.state.reload_directory().await.unwrap();
    Directory {
        server,
        dir,
        _ldap: ldap,
    }
}

impl Directory {
    fn group(&self, name: &str) -> String {
        format!("cn={name},ou=groups,{}", self.dir.base_dn())
    }

    async fn sign_in(&self, name: &str) -> SignInResponse {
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
        resp.json().await.unwrap()
    }

    async fn account(&self, name: &str, keys: bool) -> Account {
        let session = self.sign_in(name).await;
        Account::adopt(&self.server, name, session, keys).await
    }

    async fn sync(&self, apply_anyway: bool) -> store::SyncStatus {
        match directory_sync::run_once(&self.server.state, apply_anyway)
            .await
            .unwrap()
        {
            RunResult::Finished(status) => status,
            other => panic!("expected a finished run, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_sync_audits_each_user_change_once_and_the_run_once() {
    let d = directory(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        d.sign_in(name).await;
    }
    // Provisioning at sign-in.
    let provisioned = named(&d.server, "user.provisioned").await;
    assert_eq!(provisioned.len(), 3);
    assert_eq!(provisioned[0].actor_kind, "directory");
    assert_eq!(provisioned[0].target_name.as_deref(), Some("dana"));

    d.dir.set_disabled("dana", true);
    d.dir.delete_user("eli");
    let status = d.sync(false).await;
    assert_eq!(status.outcome, SyncOutcome::Ok);

    // The per-user events come from the shared check, once each.
    let disabled = one(&d.server, "user.disabled_by_directory").await;
    assert_eq!(disabled.actor_kind, "directory");
    assert_eq!(disabled.target_kind.as_deref(), Some("user"));
    assert_eq!(disabled.target_name.as_deref(), Some("dana"));
    let gone = one(&d.server, "user.gone_from_directory").await;
    assert_eq!(gone.target_name.as_deref(), Some("eli"));

    let sync = one(&d.server, "ldap.sync").await;
    assert_eq!(sync.actor_kind, "directory");
    assert_eq!(
        details(&sync),
        json!({
            "checked": 3, "disabled": 2, "enabled": 0, "gone": 1,
            "pending_grants": 0, "removals": 0, "outcome": "ok"
        })
    );
    assert!(named(&d.server, "ldap.sync_paused").await.is_empty());
    assert_intact(&d.server).await;
}

#[tokio::test]
async fn a_paused_sync_is_audited_as_paused() {
    let d = directory(|_, _| {}).await;
    for name in ["dana", "eli", "fay"] {
        d.sign_in(name).await;
    }
    for name in ["dana", "eli", "fay"] {
        d.dir.delete_user(name);
    }
    let status = d.sync(false).await;
    assert_eq!(status.outcome, SyncOutcome::Paused);
    let sync = one(&d.server, "ldap.sync").await;
    assert_eq!(details(&sync)["outcome"], "paused");
    let paused = one(&d.server, "ldap.sync_paused").await;
    assert_eq!(paused.actor_kind, "directory");
    assert_eq!(details(&paused)["gone"], 3);
    // Nothing was applied, so no user events.
    assert!(named(&d.server, "user.gone_from_directory")
        .await
        .is_empty());
    assert_intact(&d.server).await;
}

#[tokio::test]
async fn directory_admin_changes_are_audited() {
    let d = directory(|s, dir| {
        s.admin_group = Some(format!("cn=halo-ops,ou=groups,{}", dir.base_dn()));
    })
    .await;
    // Another enabled admin, so the directory may demote dana.
    d.server.add_admin("root", "password-1").await;
    d.sign_in("dana").await;
    let granted = one(&d.server, "user.admin_from_directory").await;
    assert_eq!(granted.actor_kind, "directory");
    assert_eq!(granted.target_name.as_deref(), Some("dana"));

    let dn = d.dir.user("dana").unwrap().dn;
    d.dir.remove_member("halo-ops", &dn);
    d.sync(false).await;
    let lost = one(&d.server, "user.admin_lost_directory").await;
    assert_eq!(lost.actor_kind, "directory");
    assert_eq!(lost.target_name.as_deref(), Some("dana"));
    assert_intact(&d.server).await;
}

#[tokio::test]
async fn pending_grants_are_audited_when_created_and_fulfilled() {
    let d = directory(|_, _| {}).await;
    let ada = Account::new(&d.server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&d.server, vault).await;
    let dana = d.account("dana", true).await;

    let rule = Rule {
        id: Uuid::from_u128(1),
        group_dn: d.group("halo-users"),
        group_name: "halo-users".into(),
        role: Role::Viewer,
        scope: Scope::None,
    };
    ada.append_ok(vault, EntryBody::RuleAdd { rule }, None)
        .await;

    let created: Vec<AuditRow> = named(&d.server, "pending_grant.created")
        .await
        .into_iter()
        .filter(|r| r.target_name.as_deref() == Some("dana"))
        .collect();
    assert_eq!(created.len(), 1, "{created:?}");
    let created = &created[0];
    assert_eq!(created.actor_kind, "system");
    assert_eq!(created.vault_id, Some(vault));
    assert_eq!(created.target_id, Some(dana.id()));
    assert_eq!(
        details(created),
        json!({"role": "viewer", "scope": "none", "via_rules": 1})
    );

    // Unchanged on the next recompute: no second event.
    let before = named(&d.server, "pending_grant.created").await.len();
    d.sync(false).await;
    assert_eq!(
        named(&d.server, "pending_grant.created").await.len(),
        before
    );

    // A Manager fulfils it.
    let mut body = ada.add_body(vault, &dana, Role::Viewer, Scope::None);
    if let EntryBody::Add { via_rules, .. } = &mut body {
        *via_rules = vec![Uuid::from_u128(1)];
    }
    ada.append_ok(vault, body, Some(grant_keys(dana.id(), false, &[])))
        .await;
    let fulfilled = one(&d.server, "pending_grant.fulfilled").await;
    assert_user_actor(&fulfilled, &ada);
    assert_eq!(fulfilled.target_id, Some(dana.id()));
    assert_eq!(fulfilled.vault_id, Some(vault));
    assert_eq!(
        details(&fulfilled),
        json!({"role": "viewer", "scope": "none", "seq": 2, "via_rules": 1})
    );
    let added: Vec<AuditRow> = named(&d.server, "member.added")
        .await
        .into_iter()
        .filter(|r| r.target_id == Some(dana.id()))
        .collect();
    assert_eq!(added.len(), 1);
    assert_eq!(details(&added[0])["via_rules"], 1);
    assert_intact(&d.server).await;
}

// ---- Backups and restore

#[tokio::test]
async fn the_nightly_backup_is_audited() {
    let server = TestServer::start().await;
    backup::nightly_run(&server.state).await;
    let made = one(&server, "backup.made").await;
    assert_eq!(made.actor_kind, "system");
    let details = details(&made);
    let file = details["file"].as_str().unwrap();
    assert!(file.starts_with("halo-") && file.ends_with(".db"), "{file}");
    let path = server.data_dir().join("backups").join(file);
    assert_eq!(
        details["bytes"].as_u64(),
        Some(std::fs::metadata(path).unwrap().len())
    );
    assert_intact(&server).await;
}

#[tokio::test]
async fn a_restore_records_server_restored_in_the_restored_database() {
    let dir = tempfile::tempdir().unwrap();
    let data = DataDir(dir.path().to_path_buf());
    let backup_path = dir.path().join("keep-me.db");
    {
        let db = Db::open(&data.db_path()).unwrap();
        backup::backup_to(&db, &backup_path).unwrap();
    }
    backup::restore(&backup_path, &data).unwrap();

    let db = Db::open(&data.db_path()).unwrap();
    let rows = rows_of(&db).await;
    let restored: Vec<&AuditRow> = rows
        .iter()
        .filter(|r| r.event == "server.restored")
        .collect();
    assert_eq!(restored.len(), 1, "{rows:?}");
    assert_eq!(restored[0].actor_kind, "cli");
    assert_eq!(details(restored[0]), json!({"backup": "keep-me.db"}));
    let verdict = db.run(|conn| audit_store::verify(conn)).await.unwrap();
    assert!(
        matches!(verdict, Verification::Intact { .. }),
        "{verdict:?}"
    );
    // Opening again adds nothing.
    drop(db);
    let db = Db::open(&data.db_path()).unwrap();
    let again = rows_of(&db).await;
    assert_eq!(
        again
            .iter()
            .filter(|r| r.event == "server.restored")
            .count(),
        1
    );
}

#[tokio::test]
async fn restoring_an_old_schema_records_server_restored_at_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let data = DataDir(dir.path().to_path_buf());
    let old = dir.path().join("old-backup.db");
    {
        let conn = halo_server::db::open_connection(&old).unwrap();
        for sql in &halo_server::db::MIGRATIONS[..6] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 6).unwrap();
        conn.close().map_err(|(_, e)| e).unwrap();
    }
    backup::restore(&old, &data).unwrap();
    // The restored file has no audit table yet: the marker waits.
    {
        let conn = halo_server::db::open_connection(&data.db_path()).unwrap();
        let marker: String = conn
            .query_row(
                "SELECT value FROM server_settings WHERE key = 'restored_from'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(marker, "old-backup.db");
    }

    let db = Db::open(&data.db_path()).unwrap();
    let rows = rows_of(&db).await;
    let restored: Vec<&AuditRow> = rows
        .iter()
        .filter(|r| r.event == "server.restored")
        .collect();
    assert_eq!(restored.len(), 1, "{rows:?}");
    assert_eq!(details(restored[0]), json!({"backup": "old-backup.db"}));
    assert!(rows.iter().any(|r| r.event == "server.migrated"));
    let marker_left: i64 = db
        .run(|conn| -> Result<i64, halo_server::StoreError> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM server_settings WHERE key = 'restored_from'",
                [],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(marker_left, 0);
    let verdict = db.run(|conn| audit_store::verify(conn)).await.unwrap();
    assert!(
        matches!(verdict, Verification::Intact { .. }),
        "{verdict:?}"
    );
}

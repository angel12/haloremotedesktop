//! Web admin for shared vaults: the Members column, the vault page, Remove,
//! the user page and the deletion rules, end to end.

mod common;

use common::browser::Browser;
use common::shared::{assert_quiet, grant_keys, next_event, open_stream, Account};
use halo_core_vault::fingerprint;
use halo_server::admin::{self, VaultDisposition};
use halo_server::testing::TestServer;
use halo_server_api::StreamEvent;
use halo_vault_log::{Role, Scope};
use uuid::Uuid;

const C1: Uuid = Uuid::from_u128(0xc1);
const C2: Uuid = Uuid::from_u128(0xc2);
const C3: Uuid = Uuid::from_u128(0xc3);

async fn admin_browser(server: &TestServer) -> (Browser, String) {
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(server);
    browser.sign_in(server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    (browser, csrf)
}

/// Ada adds `user` with the keys the scope needs.
async fn add(ada: &Account, vault: Uuid, user: &Account, role: Role, scope: Scope) {
    let grant = match &scope {
        Scope::All => grant_keys(user.id(), true, &[]),
        Scope::None => grant_keys(user.id(), false, &[]),
        Scope::Selected(ids) => grant_keys(user.id(), false, ids),
    };
    let body = ada.add_body(vault, user, role, scope);
    ada.append_ok(vault, body, Some(grant)).await;
}

/// Writes credential records straight into the store: `(id, deleted)`.
async fn put_credentials(server: &TestServer, vault: Uuid, credentials: &[(Uuid, bool)]) {
    let rows: Vec<(String, bool)> = credentials
        .iter()
        .map(|(id, deleted)| (id.to_string(), *deleted))
        .collect();
    server
        .state
        .db()
        .run(move |conn| {
            for (seq, (id, deleted)) in rows.iter().enumerate() {
                conn.execute(
                    "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
                     VALUES (?1, ?2, 'credential', 1, ?3, x'00', ?4, 0)",
                    rusqlite::params![vault, id, seq + 1, deleted],
                )?;
            }
            Ok::<_, admin::AdminError>(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn the_vault_page_lists_members_and_remove_cuts_one_off() {
    let server = TestServer::start().await;
    let (mut browser, csrf) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let cy = Account::new(&server, "cy").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    add(
        &ada,
        vault,
        &cy,
        Role::Viewer,
        Scope::Selected(vec![C1, C3]),
    )
    .await;
    put_credentials(&server, vault, &[(C1, false), (C2, false), (C3, true)]).await;
    let short = vault.simple().to_string()[..8].to_string();

    let list = browser.get("/admin/vaults").await;
    list.assert_status(200)
        .assert_contains("<th>Members</th>")
        .assert_contains(&format!("<a href=\"/admin/vaults/{vault}\">"))
        .assert_contains("<td>3</td>");
    let page = browser.get(&format!("/admin/vaults/{vault}")).await;
    page.assert_status(200)
        .assert_contains(&format!("<code>{short}</code>"))
        .assert_contains("<td>ada</td>")
        .assert_contains("<td>Manager</td>")
        .assert_contains("<td>Editor</td>")
        .assert_contains("<td>All</td>")
        .assert_contains("<td>1 of 2 credentials</td>")
        .assert_contains("3 entries")
        .assert_contains("data-confirm=\"Remove bob from vault");
    assert!(!page.body.contains("Key rotation pending"));
    browser
        .get(&format!("/admin/vaults/{}", Uuid::new_v4()))
        .await
        .assert_status(404);

    let mut bob_stream = open_stream(&server, &bob.session).await;
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let remove = format!("/admin/vaults/{vault}/members/{}/remove", bob.id());
    // Without the CSRF token nothing happens.
    browser.post(&remove, &[]).await.assert_status(403);
    assert_eq!(bob.vaults().await.vaults.len(), 1);
    assert_quiet(&mut bob_stream).await;

    let page = browser.submit(&remove, &[("csrf", &csrf)]).await;
    page.assert_status(200)
        .assert_contains("Removed bob from vault")
        .assert_contains("Key rotation pending since")
        .assert_contains("Removed by an admin, rotation pending");
    assert!(bob.vaults().await.vaults.is_empty());
    assert_eq!(
        next_event(&mut bob_stream).await,
        Some(StreamEvent::VaultGone { vault_gone: vault })
    );
    assert_eq!(
        next_event(&mut ada_stream).await,
        Some(StreamEvent::MembersChanged {
            members_changed: vault
        })
    );
    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
    assert!(detail.rotation_due.is_some());
    let list = browser.get("/admin/vaults").await;
    list.assert_contains("<td>2</td>");

    // Already removed: refused.
    browser
        .submit(&remove, &[("csrf", &csrf)])
        .await
        .assert_contains("That user is not a member of this vault.");
}

#[tokio::test]
async fn the_last_manager_cannot_be_removed_while_others_remain() {
    let server = TestServer::start().await;
    let (mut browser, csrf) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;

    let remove = format!("/admin/vaults/{vault}/members/{}/remove", ada.id());
    browser
        .submit(&remove, &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("Make another member a Manager in Halo first, or delete the vault.");
    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
    assert!(detail.rotation_due.is_none());
    assert!(detail.members.iter().all(|m| !m.admin_removed));

    // With a second Manager, the first can go.
    let cy = Account::new(&server, "cy").await;
    add(&ada, vault, &cy, Role::Manager, Scope::All).await;
    browser
        .submit(&remove, &[("csrf", &csrf)])
        .await
        .assert_contains("Removed ada from vault");
    // The sole remaining Manager (cy) is again protected.
    let remove_cy = format!("/admin/vaults/{vault}/members/{}/remove", cy.id());
    browser
        .submit(&remove_cy, &[("csrf", &csrf)])
        .await
        .assert_contains("Make another member a Manager in Halo first");
}

#[tokio::test]
async fn the_user_page_shows_vaults_roles_and_the_fingerprint() {
    let server = TestServer::start().await;
    let (mut browser, _) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let plain = server.add_user("plain", "password-9").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    let short = vault.simple().to_string()[..8].to_string();

    let page = browser.get(&format!("/admin/users/{}", ada.id())).await;
    page.assert_status(200)
        .assert_contains(&format!("<code>{short}</code>"))
        .assert_contains("<td>Manager</td>")
        .assert_contains(&fingerprint(&ada.keys.public()).display())
        .assert_contains("For reference. Compare fingerprints in Halo, not here.");
    let page = browser.get(&format!("/admin/users/{}", plain.id)).await;
    page.assert_status(200)
        .assert_contains("No key pair yet")
        .assert_contains("Not a member of any vault.");
    assert!(!page.body.contains("Compare fingerprints"));
    browser
        .get("/admin/users/not-a-uuid")
        .await
        .assert_status(404);
}

#[tokio::test]
async fn deleting_a_user_follows_the_shared_vault_rules() {
    let server = TestServer::start().await;
    let (mut browser, csrf) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let delete = |id: Uuid| format!("/admin/users/{id}/delete");

    // Ada is the last Manager of a vault bob is in: refused, nothing changes.
    let shared = Uuid::new_v4();
    ada.create_vault(&server, shared).await;
    add(&ada, shared, &bob, Role::Editor, Scope::All).await;
    let alone = Uuid::new_v4();
    ada.create_vault(&server, alone).await;
    browser
        .submit(&delete(ada.id()), &[("csrf", &csrf), ("vaults", "delete")])
        .await
        .assert_status(200)
        .assert_contains("Make another member a Manager in Halo first, or delete the vault.");
    let users = admin::list_users(&server.state).await.unwrap();
    assert!(users.iter().any(|u| u.user.id == ada.id()));
    assert_eq!(
        admin::vault_detail(&server.state, alone)
            .await
            .unwrap()
            .members
            .len(),
        1
    );

    // Bob is not: removed from the shared vault, which now awaits a rotation;
    // they hold nothing alone, so they aren't asked about vaults.
    let page = browser.get(&delete(bob.id())).await;
    assert!(!page.body.contains("value=\"keep\""));
    let mut ada_stream = open_stream(&server, &ada.session).await;
    browser
        .submit(&delete(bob.id()), &[("csrf", &csrf)])
        .await
        .assert_contains("Deleted bob.");
    assert_eq!(
        next_event(&mut ada_stream).await,
        Some(StreamEvent::MembersChanged {
            members_changed: shared
        })
    );
    let detail = admin::vault_detail(&server.state, shared).await.unwrap();
    assert!(detail.rotation_due.is_some());
    // The deleted user stays listed as departed until the rotation removes them.
    let (departed, live): (Vec<_>, Vec<_>) = detail.members.iter().partition(|m| m.admin_removed);
    assert_eq!((live.len(), departed.len()), (1, 1));
    assert_eq!(departed[0].username, None);

    // Ada now holds both vaults alone and is asked about them.
    browser
        .get(&delete(ada.id()))
        .await
        .assert_contains("ada is the only member of 2 vaults.");
    browser
        .submit(&delete(ada.id()), &[("csrf", &csrf)])
        .await
        .assert_contains("Choose what happens to their vaults.");
    browser
        .submit(&delete(ada.id()), &[("csrf", &csrf), ("vaults", "delete")])
        .await
        .assert_contains("Deleted ada.");
    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_co_managed_vault_survives_its_manager_and_solo_vaults_follow_the_choice() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let shared = Uuid::new_v4();
    ada.create_vault(&server, shared).await;
    add(&ada, shared, &bob, Role::Manager, Scope::All).await;
    let solo = Uuid::new_v4();
    ada.create_vault(&server, solo).await;
    let kept = Uuid::new_v4();
    // A second solo vault, to keep.
    ada.create_vault(&server, kept).await;

    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id(),
        VaultDisposition::Keep,
    )
    .await
    .unwrap();
    let live: Vec<Uuid> = admin::list_vaults(&server.state)
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.id)
        .collect();
    // Shared stays for bob; both solo vaults are kept (unreachable).
    assert!(live.contains(&shared) && live.contains(&solo) && live.contains(&kept));
    let detail = admin::vault_detail(&server.state, shared).await.unwrap();
    assert_eq!(detail.members.len(), 2);
    assert_eq!(detail.members[0].username.as_deref(), Some("bob"));
    assert!(!detail.members[0].admin_removed && detail.members[1].admin_removed);
    assert!(detail.rotation_due.is_some());
    assert!(admin::vault_detail(&server.state, solo)
        .await
        .unwrap()
        .rotation_due
        .is_none());

    // The service enforces the rule itself, not just the page.
    let cy = Account::new(&server, "cy").await;
    add(&bob, shared, &cy, Role::Viewer, Scope::None).await;
    let err = admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        bob.id(),
        VaultDisposition::Delete,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, admin::AdminError::LastManager));
}

#[tokio::test]
async fn a_vaults_only_member_cannot_be_removed_but_the_user_can_be_deleted() {
    let server = TestServer::start().await;
    let (mut browser, csrf) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;

    let remove = format!("/admin/vaults/{vault}/members/{}/remove", ada.id());
    browser
        .submit(&remove, &[("csrf", &csrf)])
        .await
        .assert_status(200)
        .assert_contains("This is the vault&#39;s only member. Delete the vault instead.");
    let err = admin::remove_member(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        ada.id(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, admin::AdminError::OnlyMember), "{err:?}");
    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
    assert!(detail.rotation_due.is_none());
    assert!(detail.members.iter().all(|m| !m.admin_removed));

    // Still so when everyone else was removed earlier: ada is the only live
    // member, whoever is waiting on the rotation.
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    admin::remove_member(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        bob.id(),
    )
    .await
    .unwrap();
    let err = admin::remove_member(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
        ada.id(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, admin::AdminError::OnlyMember), "{err:?}");

    // Deleting ada never goes through that rule: her solo vault follows the
    // keep-or-delete choice.
    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        ada.id(),
        VaultDisposition::Keep,
    )
    .await
    .unwrap();
    assert_eq!(admin::list_vaults(&server.state).await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_vault_page_shows_a_deleted_member_as_departed() {
    let server = TestServer::start().await;
    let (mut browser, _) = admin_browser(&server).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    admin::delete_user(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        bob.id(),
        VaultDisposition::Keep,
    )
    .await
    .unwrap();

    let page = browser.get(&format!("/admin/vaults/{vault}")).await;
    page.assert_status(200)
        .assert_contains("<td>(deleted user)</td>")
        .assert_contains("Removed by an admin, rotation pending")
        .assert_contains("Key rotation pending since");
    assert!(!page.body.contains("data-confirm=\"Remove (deleted"));
    // The Members column counts only live members.
    browser
        .get("/admin/vaults")
        .await
        .assert_contains("<td>1</td>");
}

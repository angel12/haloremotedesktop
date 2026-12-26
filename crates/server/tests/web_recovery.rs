//! The web admin's Recovery page and the user page's Recovery admin actions
//! (spec §3.2, §7.4).

mod common;

use common::browser::Browser;
use common::recovery::{put_body, rows_newest_first, sealed_for, WebAdmin};
use common::shared::Account;
use halo_core_vault::{fingerprint, RecoverySeed};
use halo_server::store;
use halo_server_api::ShareSeed;
use uuid::Uuid;

impl WebAdmin {
    /// Posts a user action; returns the page it redirects to.
    async fn act(&mut self, user: Uuid, action: &str) -> common::browser::Page {
        self.browser
            .submit(
                &format!("/admin/users/{user}/{action}"),
                &[("csrf", &self.csrf)],
            )
            .await
    }
}

/// `account` sets up the server's key with `seed`.
async fn set_up(account: &Account, seed: &RecoverySeed) {
    let body = put_body(account, seed);
    assert_eq!(account.put("/recovery/key", &body).await.status(), 201);
}

#[tokio::test]
async fn the_recovery_page_without_a_key() {
    let mut env = WebAdmin::new().await;
    let page = env.browser.get("/admin/settings/recovery").await;
    page.assert_status(200)
        .assert_contains("A Recovery admin sets this up in the Halo app")
        .assert_contains("href=\"/admin/settings/recovery\"");
    env.browser
        .get("/admin/settings")
        .await
        .assert_contains("href=\"/admin/settings/recovery\"");
    let mut anonymous = Browser::new(&env.server);
    let page = anonymous.get("/admin/settings/recovery").await;
    assert_eq!(page.status, 303);
}

#[tokio::test]
async fn making_and_removing_recovery_admins() {
    let mut env = WebAdmin::new().await;
    let ada = Account::new(&env.server, "ada").await;

    // The user page offers the action; afterwards ada waits (no key yet).
    let page = env.browser.get(&format!("/admin/users/{}", ada.id())).await;
    page.assert_contains("Make Recovery admin");
    let page = env.act(ada.id(), "make-recovery-admin").await;
    page.assert_contains("ada is now a Recovery admin.")
        .assert_contains("Recovery admin (waiting)")
        .assert_contains("Remove Recovery admin");
    env.one("user.recovery_admin_granted", ada.id()).await;
    assert!(rows_newest_first(&env.server, "recovery.holder_waiting")
        .await
        .is_empty());
    env.browser
        .get("/admin/users")
        .await
        .assert_contains("Recovery admin (waiting)");
    let page = env.browser.get("/admin/settings/recovery").await;
    page.assert_contains("ada").assert_contains("Waiting");

    // Ada sets up the key: confirmed, and the page shows it.
    let seed = RecoverySeed::generate();
    set_up(&ada, &seed).await;
    let expected = fingerprint(&seed.key_pair().public()).display();
    let page = env.browser.get("/admin/settings/recovery").await;
    page.assert_contains(&expected)
        .assert_contains("Confirmed")
        .assert_not_contains("Only the break-glass code remains")
        .assert_not_contains("Consider replacing the recovery key");
    let page = env.browser.get(&format!("/admin/users/{}", ada.id())).await;
    assert!(page
        .body
        .contains("<span class=\"badge\">Recovery admin</span>"));

    // Bob is flagged while a key exists: waiting, and an event says so.
    let bob = Account::new(&env.server, "bob").await;
    env.act(bob.id(), "make-recovery-admin").await;
    env.one("recovery.holder_waiting", bob.id()).await;
    let resp = ada
        .put(
            &format!("/recovery/holders/{}", bob.id()),
            &ShareSeed {
                sealed_seed: sealed_for(&bob, &seed),
            },
        )
        .await;
    assert_eq!(resp.status(), 204);

    // Removing a confirmed holder: "consider replacing".
    let page = env.act(bob.id(), "remove-recovery-admin").await;
    page.assert_contains("bob is no longer a Recovery admin.");
    env.one("user.recovery_admin_revoked", bob.id()).await;
    env.one("recovery.holder_removed", bob.id()).await;
    let page = env.browser.get("/admin/settings/recovery").await;
    page.assert_contains("Consider replacing the recovery key")
        .assert_not_contains("Only the break-glass code remains");

    // Removing the last confirmed holder.
    env.act(ada.id(), "remove-recovery-admin").await;
    let page = env.browser.get("/admin/settings/recovery").await;
    page.assert_contains("Only the break-glass code remains");
    assert_eq!(
        rows_newest_first(&env.server, "recovery.holder_removed")
            .await
            .len(),
        2
    );
}

#[tokio::test]
async fn a_key_pair_is_needed_even_for_oneself() {
    let mut env = WebAdmin::new().await;
    let dan = env.server.add_user("dan", "password-1").await;
    let page = env.browser.get(&format!("/admin/users/{}", dan.id)).await;
    page.assert_not_contains("Make Recovery admin")
        .assert_contains("needs a key pair");
    let page = env.act(dan.id, "make-recovery-admin").await;
    page.assert_contains("That user has no key pair yet");
    assert!(
        rows_newest_first(&env.server, "user.recovery_admin_granted")
            .await
            .is_empty()
    );

    // An admin may make themselves a Recovery admin, once they have keys.
    let root = env.root.id;
    let page = env.browser.get(&format!("/admin/users/{root}")).await;
    page.assert_not_contains("Make Recovery admin")
        .assert_contains("needs a key pair");
    env.act(root, "make-recovery-admin")
        .await
        .assert_contains("That user has no key pair yet");
    assert!(
        rows_newest_first(&env.server, "user.recovery_admin_granted")
            .await
            .is_empty()
    );

    let session = common::sign_in(&env.server, &env.root).await;
    common::ensure_keys(&env.server, &session).await;
    let page = env.browser.get(&format!("/admin/users/{root}")).await;
    page.assert_contains("Make Recovery admin");
    env.act(root, "make-recovery-admin")
        .await
        .assert_contains("root is now a Recovery admin.")
        .assert_contains("Remove Recovery admin");
    env.one("user.recovery_admin_granted", root).await;
    let flagged = env
        .server
        .state
        .db()
        .run(move |conn| store::is_recovery_admin(conn, root))
        .await
        .unwrap();
    assert!(flagged);

    // And remove it again.
    env.act(root, "remove-recovery-admin")
        .await
        .assert_contains("root is no longer a Recovery admin.");
    env.one("user.recovery_admin_revoked", root).await;
}

#[tokio::test]
async fn removing_the_last_confirmed_holder_warns_first() {
    let mut env = WebAdmin::new().await;
    let ada = Account::new(&env.server, "ada").await;
    let bob = Account::new(&env.server, "bob").await;
    env.act(ada.id(), "make-recovery-admin").await;
    let seed = RecoverySeed::generate();
    set_up(&ada, &seed).await;
    const WARNING: &str = "Only the break-glass code will remain.";
    let user_page = format!("/admin/users/{}", ada.id());
    let delete_page = format!("/admin/users/{}/delete", ada.id());
    env.browser.get(&user_page).await.assert_contains(WARNING);
    env.browser.get(&delete_page).await.assert_contains(WARNING);

    // With a second confirmed holder, no warning.
    env.act(bob.id(), "make-recovery-admin").await;
    let resp = ada
        .put(
            &format!("/recovery/holders/{}", bob.id()),
            &ShareSeed {
                sealed_seed: sealed_for(&bob, &seed),
            },
        )
        .await;
    assert_eq!(resp.status(), 204);
    env.browser
        .get(&user_page)
        .await
        .assert_not_contains(WARNING);
    env.browser
        .get(&delete_page)
        .await
        .assert_not_contains(WARNING);
}

#[tokio::test]
async fn the_page_counts_vaults_on_a_previous_key() {
    let mut env = WebAdmin::new().await;
    let ada = Account::new(&env.server, "ada").await;
    env.act(ada.id(), "make-recovery-admin").await;
    set_up(&ada, &RecoverySeed::generate()).await;
    env.server
        .state
        .db()
        .run(|conn| -> Result<(), halo_server::StoreError> {
            for (n, current) in [(1u8, false), (2, false), (3, true)] {
                conn.execute(
                    "INSERT INTO vault_escrow (vault_id, key_id, cak_key_id, recovery_key_id,
                                               sealed_vk, sealed_cak, updated_at)
                     VALUES (?1, 1, 2,
                             CASE WHEN ?2 THEN (SELECT id FROM recovery_keys WHERE replaced_at IS NULL)
                                  ELSE 0 END,
                             x'00', x'00', 0)",
                    rusqlite::params![Uuid::from_bytes([n; 16]), current],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    env.browser
        .get("/admin/settings/recovery")
        .await
        .assert_contains("2 vaults still use the previous recovery key");
}

#[tokio::test]
async fn recovery_admin_actions_need_the_csrf_token() {
    let mut env = WebAdmin::new().await;
    let ada = Account::new(&env.server, "ada").await;
    for action in ["make-recovery-admin", "remove-recovery-admin"] {
        let path = format!("/admin/users/{}/{action}", ada.id());
        env.browser.post(&path, &[]).await.assert_status(403);
        env.browser
            .post(&path, &[("csrf", "wrong")])
            .await
            .assert_status(403);
        let mut anonymous = Browser::new(&env.server);
        let page = anonymous.post(&path, &[("csrf", &env.csrf)]).await;
        assert_eq!(page.status, 303);
        assert_eq!(page.location(), "/admin/signin");
    }
    let id = ada.id();
    let flagged = env
        .server
        .state
        .db()
        .run(move |conn| store::is_recovery_admin(conn, id))
        .await
        .unwrap();
    assert!(!flagged);
    assert!(
        rows_newest_first(&env.server, "user.recovery_admin_granted")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn deleting_a_confirmed_holder_removes_them_and_suggests_replacing() {
    let mut env = WebAdmin::new().await;
    let ada = Account::new(&env.server, "ada").await;
    env.act(ada.id(), "make-recovery-admin").await;
    set_up(&ada, &RecoverySeed::generate()).await;
    env.browser
        .submit(
            &format!("/admin/users/{}/delete", ada.id()),
            &[("csrf", &env.csrf), ("vaults", "keep")],
        )
        .await
        .assert_contains("Deleted ada.");
    let row = env.one("recovery.holder_removed", ada.id()).await;
    assert_eq!(row.details, r#"{"state":"confirmed"}"#);
    env.browser
        .get("/admin/settings/recovery")
        .await
        .assert_contains("Consider replacing the recovery key")
        .assert_contains("Only the break-glass code remains")
        .assert_contains("No Recovery admins");
}

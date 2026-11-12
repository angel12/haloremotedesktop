//! The web admin's Recovery page and the user page's Recovery admin actions
//! (spec §3.2, §7.4).

mod common;

use common::browser::Browser;
use common::shared::Account;
use halo_core_vault::{fingerprint, seal_recovery_seed, RecoverySeed};
use halo_server::store;
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow};
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{Blob, PutRecoveryKey, ShareSeed};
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
    /// Posts a user action; returns the page it redirects to.
    async fn act(&mut self, user: Uuid, action: &str) -> common::browser::Page {
        let csrf = self.csrf.clone();
        self.browser
            .submit(&format!("/admin/users/{user}/{action}"), &[("csrf", &csrf)])
            .await
    }

    async fn rows(&self, event: &str) -> Vec<AuditRow> {
        let filter = AuditFilter {
            event_prefix: Some(event.to_string()),
            ..AuditFilter::default()
        };
        let mut rows = self
            .server
            .state
            .db()
            .run(move |conn| audit_store::query(conn, &filter, None, 1000))
            .await
            .unwrap();
        rows.retain(|r| r.event == event);
        rows
    }

    /// The one `event` row, by root through the web admin, about `target`.
    async fn one(&self, event: &str, target: Uuid) -> AuditRow {
        let rows = self.rows(event).await;
        assert_eq!(rows.len(), 1, "{event}: {rows:?}");
        let row = rows.into_iter().next().unwrap();
        assert_eq!(row.actor_kind, "admin");
        assert_eq!(row.actor_id, Some(self.root.id));
        assert_eq!(row.target_id, Some(target));
        row
    }
}

/// `account` sets up the server's key with `seed`.
async fn set_up(account: &Account, seed: &RecoverySeed) {
    let public = seed.key_pair().public();
    let body = PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: Blob(seal_recovery_seed(&account.keys.public(), account.id(), seed).unwrap()),
    };
    assert_eq!(account.put("/recovery/key", &body).await.status(), 201);
}

#[tokio::test]
async fn the_recovery_page_without_a_key() {
    let mut env = env().await;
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
    let mut env = env().await;
    let ada = Account::new(&env.server, "ada").await;

    // The user page offers the action; afterwards ada waits (no key yet).
    let page = env.browser.get(&format!("/admin/users/{}", ada.id())).await;
    page.assert_contains("Make Recovery admin");
    let page = env.act(ada.id(), "make-recovery-admin").await;
    page.assert_contains("ada is now a Recovery admin.")
        .assert_contains("Recovery admin (waiting)")
        .assert_contains("Remove Recovery admin");
    env.one("user.recovery_admin_granted", ada.id()).await;
    assert!(env.rows("recovery.holder_waiting").await.is_empty());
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
                sealed_seed: Blob(seal_recovery_seed(&bob.keys.public(), bob.id(), &seed).unwrap()),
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
    assert_eq!(env.rows("recovery.holder_removed").await.len(), 2);
}

#[tokio::test]
async fn a_key_pair_is_needed_even_for_oneself() {
    let mut env = env().await;
    let dan = env.server.add_user("dan", "password-1").await;
    let page = env.browser.get(&format!("/admin/users/{}", dan.id)).await;
    page.assert_not_contains("Make Recovery admin")
        .assert_contains("needs a key pair");
    let page = env.act(dan.id, "make-recovery-admin").await;
    page.assert_contains("That user has no key pair yet");
    assert!(env.rows("user.recovery_admin_granted").await.is_empty());

    // An admin may make themselves a Recovery admin, once they have keys.
    let root = env.root.id;
    let page = env.browser.get(&format!("/admin/users/{root}")).await;
    page.assert_not_contains("Make Recovery admin")
        .assert_contains("needs a key pair");
    env.act(root, "make-recovery-admin")
        .await
        .assert_contains("That user has no key pair yet");
    assert!(env.rows("user.recovery_admin_granted").await.is_empty());

    let session = common::sign_in(&env.server, &env.root).await;
    common::ensure_keys(&env.server, &session).await;
    let page = env.browser.get(&format!("/admin/users/{root}")).await;
    page.assert_contains("Make Recovery admin");
    env.act(root, "make-recovery-admin")
        .await
        .assert_contains("root is now a Recovery admin.")
        .assert_contains("Remove Recovery admin");
    let row = env.one("user.recovery_admin_granted", root).await;
    assert_eq!(row.actor_id, row.target_id);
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
    let mut env = env().await;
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
                sealed_seed: Blob(seal_recovery_seed(&bob.keys.public(), bob.id(), &seed).unwrap()),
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
    let mut env = env().await;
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
    let mut env = env().await;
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
    assert!(env.rows("user.recovery_admin_granted").await.is_empty());
}

#[tokio::test]
async fn deleting_a_confirmed_holder_removes_them_and_suggests_replacing() {
    let mut env = env().await;
    let ada = Account::new(&env.server, "ada").await;
    env.act(ada.id(), "make-recovery-admin").await;
    set_up(&ada, &RecoverySeed::generate()).await;
    let csrf = env.csrf.clone();
    env.browser
        .submit(
            &format!("/admin/users/{}/delete", ada.id()),
            &[("csrf", &csrf), ("vaults", "keep")],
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

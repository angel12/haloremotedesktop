//! The web admin's side of recovery (spec §5.3, §5.6, §7.4): **Reset
//! keys…**, the "Recovery requested" and "Keys reset" badges, and open
//! requests with **Deny** and, only without a recovery key, **Approve**.

mod common;

use common::browser::Browser;
use common::recovery::{
    assert_chain, create, first_holder, mine, new_keys, refresh, rows_newest_first, WebAdmin,
};
use common::shared::{next_event, open_stream, Account};
use common::{expect_error, sign_in};
use halo_core_vault::RecoverySeed;
use halo_server::{admin, audit::AuditActor};
use halo_server_api::{Blob, ErrorCode, KeyPair, RequestState, SignOutReason, StreamEvent};
use uuid::Uuid;

impl WebAdmin {
    async fn post(&mut self, path: &str, extra: &[(&str, &str)]) -> common::browser::Page {
        let mut fields = vec![("csrf", self.csrf.as_str())];
        fields.extend_from_slice(extra);
        self.browser.submit(path, &fields).await
    }

    async fn user_page(&mut self, user: Uuid) -> common::browser::Page {
        self.browser.get(&format!("/admin/users/{user}")).await
    }
}

#[tokio::test]
async fn reset_keys_rejects_a_name_from_before_a_directory_rename() {
    let mut env = WebAdmin::new().await;
    let user = env.server.add_admin("dana", "password-1").await;
    env.user_page(user.id).await.assert_contains("dana");
    env.server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute(
                "UPDATE users SET username = 'danielle' WHERE id = ?1",
                [user.id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let path = format!("/admin/users/{}/reset-keys", user.id);
    env.post(&path, &[("username", "dana")])
        .await
        .assert_contains("Type the username");
    assert!(rows_newest_first(&env.server, "user.keys_reset")
        .await
        .is_empty());
}

#[tokio::test]
async fn reset_keys_needs_the_typed_username_and_signs_everything_out() {
    let mut env = WebAdmin::new().await;
    let bob_user = env.server.add_admin("bob", "password-1").await;
    let bob = Account::adopt(
        &env.server,
        "bob",
        sign_in(&env.server, &bob_user).await,
        true,
    )
    .await;
    let mut bob_web = Browser::new(&env.server);
    bob_web.sign_in(&env.server, &bob_user).await;
    let mut stream = open_stream(&env.server, &bob.session).await;

    let page = env.user_page(bob.id()).await;
    page.assert_contains("Reset keys")
        .assert_not_contains("Keys reset")
        .assert_not_contains("Recovery requested");

    // A mistyped name changes nothing.
    let path = format!("/admin/users/{}/reset-keys", bob.id());
    let page = env.post(&path, &[("username", "bobx")]).await;
    page.assert_contains("Type the username");
    assert!(rows_newest_first(&env.server, "user.keys_reset")
        .await
        .is_empty());
    assert_eq!(bob.get("/me/keypair").await.status(), 200);

    // Not for oneself.
    let page = env
        .post(
            &format!("/admin/users/{}/reset-keys", env.root.id),
            &[("username", "root")],
        )
        .await;
    page.assert_contains("your own account");
    assert!(rows_newest_first(&env.server, "user.keys_reset")
        .await
        .is_empty());

    let page = env.post(&path, &[("username", "bob")]).await;
    page.assert_contains("Reset bob&#39;s keys")
        .assert_contains("Keys reset");
    let row = env.one("user.keys_reset", bob.id()).await;
    assert!(row.details.contains("\"devices\":1"), "{}", row.details);
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    expect_error(
        refresh(&env.server, &bob.session).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;
    // Bob's web admin session ended too.
    let page = bob_web.get("/admin/users").await;
    assert_eq!(page.status.as_u16(), 303);
    env.browser
        .get("/admin/users")
        .await
        .assert_contains("Keys reset");

    // The next sign-in goes into recovery; a key pair can't just be uploaded.
    let session = sign_in(&env.server, &bob_user).await;
    assert!(session.keys_reset);
    assert!(!session.has_keypair);
    assert_eq!(session.recovery_request, None);
    let bob = Account::adopt(&env.server, "bob", session, false).await;
    expect_error(bob.get("/me/keypair").await, 404, ErrorCode::NotFound).await;
    let public = bob.keys.public();
    let resp = bob
        .put(
            "/me/keypair",
            &KeyPair {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                wrapped_by_passphrase: Blob(vec![3; 120]),
                wrapped_by_recovery: Blob(vec![4; 120]),
            },
        )
        .await;
    expect_error(resp, 409, ErrorCode::KeysReset).await;

    // A request then works, and without a recovery key a web admin approves.
    let keys = new_keys();
    let made = create(&bob, &keys).await;
    let page = env.user_page(bob.id()).await;
    page.assert_contains("Recovery requested")
        .assert_contains(&format!("/requests/{}/deny", made.id))
        .assert_contains(&format!("/requests/{}/approve", made.id));
    env.browser
        .get("/admin/users")
        .await
        .assert_contains("Recovery requested");
    let mut stream = open_stream(&env.server, &bob.session).await;
    let page = env
        .post(
            &format!("/admin/users/{}/requests/{}/approve", bob.id(), made.id),
            &[],
        )
        .await;
    page.assert_contains("Approved bob&#39;s recovery request")
        .assert_not_contains("Keys reset")
        .assert_not_contains("Recovery requested");
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::RecoveryRequest {
            recovery_request: RequestState::Approved
        })
    );
    let row = env.one("recovery.request_approved", bob.id()).await;
    assert!(row.details.contains(&made.id.to_string()));
    let pair: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    assert_eq!(pair.public_x25519.as_bytes(), keys.public().x25519);
    assert_eq!(mine(&bob).await.state, RequestState::Approved);
    // No recovery key signed it, so there is no statement to serve.
    expect_error(
        bob.get(&format!("/users/{}/key-reset", bob.id())).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    let session = sign_in(&env.server, &bob_user).await;
    assert!(!session.keys_reset);
    assert!(session.has_keypair);
    assert_chain(&env.server).await;
}

#[tokio::test]
async fn approve_is_offered_only_without_a_recovery_key_and_deny_always() {
    let mut env = WebAdmin::new().await;
    first_holder(&env.server, "ada", &RecoverySeed::generate()).await;
    let bob = Account::new(&env.server, "bob").await;
    let made = create(&bob, &new_keys()).await;

    let deny = format!("/admin/users/{}/requests/{}/deny", bob.id(), made.id);
    let approve = format!("/admin/users/{}/requests/{}/approve", bob.id(), made.id);
    let page = env.user_page(bob.id()).await;
    page.assert_contains("Recovery requested")
        .assert_contains(&deny)
        .assert_not_contains(&approve);

    // Posting Approve anyway is refused while the server has a key.
    let page = env.post(&approve, &[]).await;
    page.assert_contains(
        "This server has a recovery key: a Recovery admin approves requests in the Halo app.",
    );
    assert_eq!(mine(&bob).await.state, RequestState::Open);
    assert!(rows_newest_first(&env.server, "recovery.request_approved")
        .await
        .is_empty());

    let mut stream = open_stream(&env.server, &bob.session).await;
    let page = env.post(&deny, &[]).await;
    page.assert_contains("Denied bob&#39;s recovery request")
        .assert_not_contains("Recovery requested");
    assert_eq!(
        next_event(&mut stream).await,
        Some(StreamEvent::RecoveryRequest {
            recovery_request: RequestState::Denied
        })
    );
    env.one("recovery.request_denied", bob.id()).await;
    assert_eq!(mine(&bob).await.state, RequestState::Denied);

    // Denying again finds nothing open.
    let page = env.post(&deny, &[]).await;
    page.assert_contains("no longer open");
    assert_eq!(
        rows_newest_first(&env.server, "recovery.request_denied")
            .await
            .len(),
        1
    );
    assert_chain(&env.server).await;
}

#[tokio::test]
async fn a_request_whose_device_was_signed_out_cant_be_approved() {
    let mut env = WebAdmin::new().await;
    let bob = Account::new(&env.server, "bob").await;
    let made = create(&bob, &new_keys()).await;

    // The request is bob's, not root's: the path must name its user.
    let wrong = format!("/admin/users/{}/requests/{}/approve", env.root.id, made.id);
    env.post(&wrong, &[])
        .await
        .assert_contains("no longer open");
    let wrong = format!("/admin/users/{}/requests/{}/deny", env.root.id, made.id);
    env.post(&wrong, &[])
        .await
        .assert_contains("no longer open");
    assert_eq!(mine(&bob).await.state, RequestState::Open);

    admin::revoke_device(&env.server.state, &AuditActor::cli(), bob.session.device_id)
        .await
        .unwrap();
    let page = env.user_page(bob.id()).await;
    page.assert_contains("from Device signed out");
    let approve = format!("/admin/users/{}/requests/{}/approve", bob.id(), made.id);
    let page = env.post(&approve, &[]).await;
    page.assert_contains("has been signed out")
        .assert_contains("Recovery requested");
    assert!(rows_newest_first(&env.server, "recovery.request_approved")
        .await
        .is_empty());
    assert!(rows_newest_first(&env.server, "recovery.request_denied")
        .await
        .is_empty());
    assert_chain(&env.server).await;
}

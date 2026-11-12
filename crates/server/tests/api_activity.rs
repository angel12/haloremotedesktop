//! `GET /me/activity`: a user's own audit events (spec §6.2, §7.3).

mod common;

use common::{client, sign_in};
use halo_server::audit::{self, AuditActor, AuditEvent};
use halo_server::store::audit as audit_store;
use halo_server::testing::TestServer;
use halo_server_api::ActivityPage;
use serde_json::json;
use uuid::Uuid;

async fn activity(server: &TestServer, access: &str, query: &str) -> ActivityPage {
    let resp = client()
        .get(server.api(&format!("/me/activity{query}")))
        .bearer_auth(access)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

/// Appends `count` `signin.ok` rows for `user` at `time`; returns their seqs.
async fn seed(server: &TestServer, user: Uuid, time: i64, count: usize) -> Vec<i64> {
    server
        .state
        .db()
        .run(move |conn| -> Result<Vec<i64>, halo_server::StoreError> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut seqs = Vec::new();
            for _ in 0..count {
                let actor = AuditActor::user(user, Some("seed".into()), None, None);
                let event = AuditEvent::new(actor, audit::auth::SIGNIN_OK);
                seqs.push(audit_store::append(&tx, &event, time)?);
            }
            tx.commit()?;
            Ok(seqs)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_user_sees_their_own_events_and_nobody_elses() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    let a = sign_in(&server, &ada).await;
    let b = sign_in(&server, &bob).await;
    server.clock.advance(31);
    let resp = client()
        .post(server.api("/me/password"))
        .bearer_auth(&a.access)
        .json(&json!({ "current": "password-1", "new": "password-22", "totp": server.totp(&ada) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    // Changing the password signs the other devices out, not this one.
    let page = activity(&server, &a.access, "").await;
    assert!(!page.more);
    let names: Vec<_> = page.events.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(names, ["password.changed", "signin.ok"]);
    assert_eq!(page.events[0].summary, "Password changed");
    assert_eq!(page.events[0].device_name.as_deref(), Some("Test Mac"));
    assert_eq!(page.events[0].ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(page.events[1].summary, "Signed in");
    assert!(page.events[0].seq > page.events[1].seq, "newest first");

    let page = activity(&server, &b.access, "").await;
    let names: Vec<_> = page.events.iter().map(|e| e.event.as_str()).collect();
    assert_eq!(names, ["signin.ok"]);
}

#[tokio::test]
async fn activity_needs_a_signed_in_device() {
    let server = TestServer::start().await;
    let resp = client()
        .get(server.api("/me/activity"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}

#[tokio::test]
async fn activity_pages_fifty_at_a_time() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let a = sign_in(&server, &ada).await;
    let now = server.state.now();
    seed(&server, ada.id, now, 59).await;
    let first = activity(&server, &a.access, "").await;
    assert_eq!(first.events.len(), 50);
    assert!(first.more);
    let last = first.events.last().unwrap().seq;
    let second = activity(&server, &a.access, &format!("?before={last}")).await;
    assert_eq!(second.events.len(), 10, "59 seeded plus the sign-in");
    assert!(!second.more);
    assert!(second.events[0].seq < last);
}

#[tokio::test]
async fn activity_reaches_back_ninety_days() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let a = sign_in(&server, &ada).await;
    let now = server.state.now();
    let old = seed(&server, ada.id, now - 91 * 86_400, 1).await;
    let edge = seed(&server, ada.id, now - 89 * 86_400, 1).await;
    let seqs: Vec<u64> = activity(&server, &a.access, "")
        .await
        .events
        .iter()
        .map(|e| e.seq)
        .collect();
    assert!(seqs.contains(&(edge[0] as u64)));
    assert!(!seqs.contains(&(old[0] as u64)));
}

#[tokio::test]
async fn summaries_are_plain_sentences() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let a = sign_in(&server, &ada).await;
    let id = ada.id;
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let admin = AuditActor::admin(Uuid::new_v4(), "root".into(), None);
            let events = [
                AuditEvent::new(AuditActor::system(), audit::auth::SIGNIN_FAILED)
                    .target_user(id, "ada")
                    .detail("reason", "wrong_password"),
                AuditEvent::new(admin.clone(), audit::auth::DEVICE_REVOKED)
                    .target_user(id, "ada")
                    .detail("by", "admin"),
                AuditEvent::new(admin, "something.unknown").target_user(id, "ada"),
            ];
            for event in &events {
                audit_store::append(&tx, event, 1_700_000_000)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
    let page = activity(&server, &a.access, "").await;
    let summaries: Vec<_> = page.events.iter().map(|e| e.summary.as_str()).collect();
    assert_eq!(
        summaries,
        [
            "something.unknown",
            "Device revoked by an administrator",
            "Sign-in failed: wrong password",
            "Signed in"
        ]
    );
    // An administrator's address is not shown to the user it acted on.
    assert!(page.events[0].ip.is_none());
}

#[tokio::test]
async fn an_admin_revoke_shows_to_the_owner_with_the_device_name() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let a = sign_in(&server, &ada).await;
    // A second device, which the administrator revokes.
    let second = sign_in(&server, &ada).await;
    halo_server::admin::revoke_device(
        &server.state,
        &AuditActor::admin(
            Uuid::new_v4(),
            "root".into(),
            Some("10.9.9.9".parse().unwrap()),
        ),
        second.device_id,
    )
    .await
    .unwrap();
    let page = activity(&server, &a.access, "").await;
    let revoked = &page.events[0];
    assert_eq!(revoked.event, "device.revoked");
    assert_eq!(revoked.summary, "Device revoked by an administrator");
    assert_eq!(revoked.device_name.as_deref(), Some("Test Mac"));
    assert!(revoked.ip.is_none(), "the admin's address stays hidden");
}

#[tokio::test]
async fn another_users_device_is_not_named_to_a_target() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    let a = sign_in(&server, &ada).await;
    let b = sign_in(&server, &bob).await;
    // Bob (with his device) acts on ada: ada is only the target.
    let (ada_id, bob_id, bob_device) = (ada.id, bob.id, b.device_id);
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            let actor = AuditActor::user(bob_id, Some("bob".into()), None, Some(bob_device));
            let event =
                AuditEvent::new(actor, audit::vault::MEMBER_ADDED).target_user(ada_id, "ada");
            audit_store::append(conn, &event, 1_700_000_000)?;
            Ok(())
        })
        .await
        .unwrap();
    let page = activity(&server, &a.access, "").await;
    assert_eq!(page.events[0].event, "member.added");
    assert!(page.events[0].device_name.is_none());
    assert!(page.events[0].ip.is_none());
}

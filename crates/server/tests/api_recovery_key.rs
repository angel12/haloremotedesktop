//! The server's recovery key, its holders and break-glass sessions (spec
//! §3, §7.3): `/recovery/key`, `/recovery/successor`, `/recovery/holders`,
//! `/recovery/seed` and `/recovery/challenge`.

mod common;

use common::shared::{next_event, open_stream, Account};
use common::{client, expect_error, sign_in};
use halo_core_vault::{open_recovery_seed, seal_recovery_seed, RecoverySeed, UserKeyPair};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store;
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow};
use halo_server::testing::TestServer;
use halo_server_api::{
    Blob, Challenge, ChallengeAnswer, ErrorCode, Holder, HolderState, MySeed, PostSuccessor,
    PutRecoveryKey, RecoveryKeyInfo, RefreshResponse, SealedSeed, ShareSeed, StreamEvent,
};
use halo_vault_log::{PublicKeys, SuccessorStatement};
use serde_json::json;
use uuid::Uuid;

/// The proof context of a break-glass answer.
const PROOF_CONTEXT: &[u8] = b"halo recovery proof v1";

fn log_keys(keys: &UserKeyPair) -> PublicKeys {
    let public = keys.public();
    PublicKeys {
        x25519: public.x25519,
        ed25519: public.ed25519,
    }
}

fn sealed_for(account: &Account, seed: &RecoverySeed) -> Blob {
    Blob(seal_recovery_seed(&account.keys.public(), account.id(), seed).unwrap())
}

fn put_body(account: &Account, seed: &RecoverySeed) -> PutRecoveryKey {
    let public = seed.key_pair().public();
    PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: sealed_for(account, seed),
    }
}

/// A successor statement from `old` to `new`, signed by `signer`.
fn statement(old: &RecoverySeed, new: &RecoverySeed, signer: &RecoverySeed) -> Blob {
    let st = SuccessorStatement {
        old: log_keys(&old.key_pair()),
        new: log_keys(&new.key_pair()),
        time: 1_700_000_100,
    };
    let signature = signer.key_pair().sign(&st.signing_message());
    Blob(st.into_signed(signature).to_bytes())
}

fn successor_body(
    old: &RecoverySeed,
    new: &RecoverySeed,
    signer: &RecoverySeed,
    holders: &[&Account],
) -> PostSuccessor {
    let public = new.key_pair().public();
    PostSuccessor {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        statement: statement(old, new, signer),
        sealed_seeds: holders
            .iter()
            .map(|h| SealedSeed {
                user_id: h.id(),
                sealed: sealed_for(h, new),
            })
            .collect(),
    }
}

/// Flags (or unflags) `user` as a Recovery admin, as the CLI would.
async fn set_flag(server: &TestServer, user: Uuid, on: bool) {
    admin::change_recovery_admin(&server.state, &AuditActor::cli(), user, on)
        .await
        .unwrap();
}

/// Sets the flag in the store only, skipping the key-pair check.
async fn force_flag(server: &TestServer, user: Uuid) {
    let now = server.state.now();
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            store::set_recovery_admin(conn, user, true)?;
            store::recovery::flag_holder(conn, user, None, now)
        })
        .await
        .unwrap();
}

async fn setup(account: &Account, seed: &RecoverySeed) -> reqwest::Response {
    account.put("/recovery/key", &put_body(account, seed)).await
}

/// A flagged account that set up the server's key with `seed`.
async fn first_holder(server: &TestServer, name: &str, seed: &RecoverySeed) -> Account {
    let account = Account::new(server, name).await;
    set_flag(server, account.id(), true).await;
    let resp = setup(&account, seed).await;
    assert_eq!(resp.status(), 201);
    account
}

async fn share(by: &Account, to: &Account, seed: &RecoverySeed) -> reqwest::Response {
    by.put(
        &format!("/recovery/holders/{}", to.id()),
        &ShareSeed {
            sealed_seed: sealed_for(to, seed),
        },
    )
    .await
}

async fn holders(account: &Account) -> Vec<Holder> {
    let resp = account.get("/recovery/holders").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

async fn my_seed(account: &Account) -> MySeed {
    let resp = account.get("/recovery/seed").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

async fn key_info(account: &Account) -> RecoveryKeyInfo {
    let resp = account.get("/recovery/key").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

async fn rows(server: &TestServer, event: &str) -> Vec<AuditRow> {
    let filter = AuditFilter {
        event_prefix: Some(event.to_string()),
        ..AuditFilter::default()
    };
    let mut rows = server
        .state
        .db()
        .run(move |conn| audit_store::query(conn, &filter, None, 1000))
        .await
        .unwrap();
    rows.retain(|r| r.event == event);
    rows.reverse();
    rows
}

#[tokio::test]
async fn a_flagged_user_sets_up_the_first_key() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    expect_error(
        ada.get("/recovery/key").await,
        404,
        ErrorCode::RecoveryNotSetUp,
    )
    .await;
    set_flag(&server, ada.id(), true).await;
    let seed = RecoverySeed::generate();
    let resp = setup(&ada, &seed).await;
    assert_eq!(resp.status(), 201);
    let created: RecoveryKeyInfo = resp.json().await.unwrap();
    let public = seed.key_pair().public();

    let info = key_info(&ada).await;
    assert_eq!(info, created);
    assert_eq!(info.public_x25519.as_bytes(), public.x25519);
    assert_eq!(info.public_ed25519.as_bytes(), public.ed25519);
    assert_eq!(info.created_at, server.state.now());
    assert!(info.successors.is_empty());

    // Any signed-in user reads it.
    let bob = Account::new(&server, "bob").await;
    assert_eq!(key_info(&bob).await, info);

    // The setter is a confirmed holder with their seed.
    let mine = my_seed(&ada).await;
    assert_eq!(mine.recovery_key_created_at, info.created_at);
    let list = holders(&ada).await;
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0].user_id, list[0].state),
        (ada.id(), HolderState::Confirmed)
    );

    let created = rows(&server, "recovery.key_created").await;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].actor_kind, "user");
    assert_eq!(created[0].actor_id, Some(ada.id()));
    assert_eq!(created[0].ip.as_deref(), Some("127.0.0.1"));
}

#[tokio::test]
async fn the_stored_seed_is_the_one_uploaded() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    set_flag(&server, ada.id(), true).await;
    let seed = RecoverySeed::generate();
    let body = put_body(&ada, &seed);
    assert_eq!(ada.put("/recovery/key", &body).await.status(), 201);
    assert_eq!(my_seed(&ada).await.sealed_seed, body.sealed_seed);
    let opened = open_recovery_seed(
        &ada.keys,
        ada.id(),
        my_seed(&ada).await.sealed_seed.as_bytes(),
    )
    .unwrap();
    assert_eq!(opened.as_bytes(), seed.as_bytes());
}

#[tokio::test]
async fn setup_is_refused_without_the_flag_a_key_pair_or_when_a_key_exists() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();

    // Not flagged.
    let cy = Account::new(&server, "cy").await;
    expect_error(setup(&cy, &seed).await, 403, ErrorCode::NotRecoveryAdmin).await;

    // Flagged, but no key pair.
    let dan = server.add_user("dan", "password-1").await;
    let dan_session = sign_in(&server, &dan).await;
    force_flag(&server, dan.id).await;
    let resp = client()
        .put(server.api("/recovery/key"))
        .bearer_auth(&dan_session.access)
        .json(&put_body(&cy, &seed))
        .send()
        .await
        .unwrap();
    expect_error(resp, 403, ErrorCode::Forbidden).await;

    // Bad sizes.
    let ada = Account::new(&server, "ada").await;
    set_flag(&server, ada.id(), true).await;
    let mut short = put_body(&ada, &seed);
    short.public_x25519 = Blob(vec![1; 31]);
    expect_error(
        ada.put("/recovery/key", &short).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let mut empty = put_body(&ada, &seed);
    empty.sealed_seed = Blob(Vec::new());
    expect_error(
        ada.put("/recovery/key", &empty).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let mut huge = put_body(&ada, &seed);
    huge.sealed_seed = Blob(vec![1; 4097]);
    expect_error(
        ada.put("/recovery/key", &huge).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;

    // The first works; a second is a conflict.
    assert_eq!(setup(&ada, &seed).await.status(), 201);
    let bob = Account::new(&server, "bob").await;
    set_flag(&server, bob.id(), true).await;
    expect_error(
        setup(&bob, &RecoverySeed::generate()).await,
        409,
        ErrorCode::RecoveryExists,
    )
    .await;
    expect_error(
        setup(&ada, &RecoverySeed::generate()).await,
        409,
        ErrorCode::RecoveryExists,
    )
    .await;
    assert_eq!(rows(&server, "recovery.key_created").await.len(), 1);
}

#[tokio::test]
async fn sign_in_and_refresh_report_the_recovery_admin_flag() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    assert!(!sign_in(&server, &ada).await.recovery_admin);
    let session = sign_in(&server, &ada).await;
    force_flag(&server, ada.id).await;
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": session.refresh }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let refreshed: RefreshResponse = resp.json().await.unwrap();
    assert!(refreshed.recovery_admin);
    assert!(sign_in(&server, &ada).await.recovery_admin);
}

#[tokio::test]
async fn a_flagged_user_waits_until_a_holder_shares_the_seed() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    let mut ada_stream = open_stream(&server, &ada.session).await;

    set_flag(&server, bob.id(), true).await;
    assert_eq!(
        next_event(&mut ada_stream).await,
        Some(StreamEvent::RecoveryHolders {
            recovery_holders: 1
        })
    );
    let waiting = rows(&server, "recovery.holder_waiting").await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].target_id, Some(bob.id()));

    // Bob waits: no seed, no holder endpoints.
    expect_error(bob.get("/recovery/seed").await, 404, ErrorCode::NotFound).await;
    expect_error(
        bob.get("/recovery/holders").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;

    // Ada sees bob waiting, with his public keys.
    let list = holders(&ada).await;
    let entry = list.iter().find(|h| h.user_id == bob.id()).unwrap();
    assert_eq!(entry.state, HolderState::Waiting);
    assert_eq!(entry.username, "bob");
    let bob_public = bob.keys.public();
    assert_eq!(entry.public_x25519.as_bytes(), bob_public.x25519);
    assert_eq!(entry.public_ed25519.as_bytes(), bob_public.ed25519);

    let resp = share(&ada, &bob, &seed).await;
    assert_eq!(resp.status(), 204);
    let mine = my_seed(&bob).await;
    let opened = open_recovery_seed(&bob.keys, bob.id(), mine.sealed_seed.as_bytes()).unwrap();
    assert_eq!(opened.as_bytes(), seed.as_bytes());
    assert!(holders(&bob)
        .await
        .iter()
        .all(|h| h.state == HolderState::Confirmed));

    let confirmed = rows(&server, "recovery.holder_confirmed").await;
    assert_eq!(confirmed.len(), 1);
    assert_eq!(confirmed[0].actor_kind, "user");
    assert_eq!(confirmed[0].actor_id, Some(ada.id()));
    assert_eq!(confirmed[0].target_id, Some(bob.id()));
    assert_eq!(confirmed[0].target_name.as_deref(), Some("bob"));

    // Sharing again is a conflict.
    expect_error(share(&ada, &bob, &seed).await, 409, ErrorCode::Conflict).await;
}

#[tokio::test]
async fn sharing_is_refused_for_unflagged_or_keyless_users_and_by_non_holders() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let cy = Account::new(&server, "cy").await;
    expect_error(share(&ada, &cy, &seed).await, 404, ErrorCode::NotFound).await;

    let dan = server.add_user("dan", "password-1").await;
    force_flag(&server, dan.id).await;
    let resp = ada
        .put(
            &format!("/recovery/holders/{}", dan.id),
            &ShareSeed {
                sealed_seed: Blob(vec![9; 80]),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::BadRequest).await;

    // A non-holder can't share.
    let bob = Account::new(&server, "bob").await;
    set_flag(&server, bob.id(), true).await;
    expect_error(
        share(&cy, &bob, &seed).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    expect_error(
        share(&bob, &bob, &seed).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    assert!(rows(&server, "recovery.holder_confirmed").await.is_empty());
}

#[tokio::test]
async fn a_valid_successor_replaces_the_key_and_keeps_the_holders() {
    let server = TestServer::start().await;
    let first = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &first).await;
    let bob = Account::new(&server, "bob").await;
    set_flag(&server, bob.id(), true).await;
    assert_eq!(share(&ada, &bob, &first).await.status(), 204);

    let second = RecoverySeed::generate();
    let body = successor_body(&first, &second, &first, &[&ada, &bob]);
    let resp = ada.post("/recovery/successor", &body).await;
    assert_eq!(resp.status(), 200);
    let info: RecoveryKeyInfo = resp.json().await.unwrap();
    assert_eq!(info, key_info(&bob).await);
    assert_eq!(
        info.public_ed25519.as_bytes(),
        second.key_pair().public().ed25519
    );
    assert_eq!(info.successors, vec![body.statement.clone()]);
    for holder in [&ada, &bob] {
        let mine = my_seed(holder).await;
        let opened =
            open_recovery_seed(&holder.keys, holder.id(), mine.sealed_seed.as_bytes()).unwrap();
        assert_eq!(opened.as_bytes(), second.as_bytes());
    }

    // A second replacement, by bob, without ada's seed: ada waits again.
    let third = RecoverySeed::generate();
    let body2 = successor_body(&second, &third, &second, &[&bob]);
    assert_eq!(bob.post("/recovery/successor", &body2).await.status(), 200);
    let info = key_info(&ada).await;
    assert_eq!(info.successors, vec![body.statement, body2.statement]);
    expect_error(ada.get("/recovery/seed").await, 404, ErrorCode::NotFound).await;
    let list = holders(&bob).await;
    let state = |id| list.iter().find(|h| h.user_id == id).unwrap().state;
    assert_eq!(state(ada.id()), HolderState::Waiting);
    assert_eq!(state(bob.id()), HolderState::Confirmed);

    let replaced = rows(&server, "recovery.key_replaced").await;
    assert_eq!(replaced.len(), 2);
    assert_eq!(replaced[1].actor_id, Some(bob.id()));

    // Going back to an earlier key is refused, though `third` signs it.
    let back = successor_body(&third, &first, &third, &[&bob]);
    expect_error(
        bob.post("/recovery/successor", &back).await,
        400,
        ErrorCode::StatementInvalid,
    )
    .await;
    assert_eq!(rows(&server, "recovery.key_replaced").await.len(), 2);
}

#[tokio::test]
async fn bad_successors_are_refused() {
    let server = TestServer::start().await;
    let first = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &first).await;
    let second = RecoverySeed::generate();
    let other = RecoverySeed::generate();

    // Signed by the wrong key.
    let wrong_signer = successor_body(&first, &second, &second, &[&ada]);
    // Naming another old key.
    let wrong_old = successor_body(&other, &second, &other, &[&ada]);
    // The statement names `second`, the body posts `other`.
    let mut wrong_new = successor_body(&first, &second, &first, &[&ada]);
    let public = other.key_pair().public();
    wrong_new.public_x25519 = Blob(public.x25519.to_vec());
    wrong_new.public_ed25519 = Blob(public.ed25519.to_vec());
    // The same key again.
    let unchanged = successor_body(&first, &first, &first, &[&ada]);
    // Not a statement at all.
    let mut garbage = successor_body(&first, &second, &first, &[&ada]);
    garbage.statement = Blob(vec![7; 40]);
    for body in [wrong_signer, wrong_old, wrong_new, unchanged, garbage] {
        expect_error(
            ada.post("/recovery/successor", &body).await,
            400,
            ErrorCode::StatementInvalid,
        )
        .await;
    }

    // A seed for someone who isn't a confirmed holder.
    let cy = Account::new(&server, "cy").await;
    let to_cy = successor_body(&first, &second, &first, &[&ada, &cy]);
    expect_error(
        ada.post("/recovery/successor", &to_cy).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;

    // A non-holder can't replace.
    let good = successor_body(&first, &second, &first, &[&ada]);
    expect_error(
        cy.post("/recovery/successor", &good).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;

    // Nothing changed.
    let info = key_info(&ada).await;
    assert_eq!(
        info.public_ed25519.as_bytes(),
        first.key_pair().public().ed25519
    );
    assert!(info.successors.is_empty());
    assert!(rows(&server, "recovery.key_replaced").await.is_empty());
}

async fn challenge(account: &Account) -> Vec<u8> {
    let resp = account.post("/recovery/challenge", &json!({})).await;
    assert_eq!(resp.status(), 200);
    let challenge: Challenge = resp.json().await.unwrap();
    assert_eq!(challenge.nonce.len(), 32);
    challenge.nonce.0
}

fn answer(seed: &RecoverySeed, nonce: &[u8], device: Uuid) -> ChallengeAnswer {
    let mut message = PROOF_CONTEXT.to_vec();
    message.extend_from_slice(nonce);
    message.extend_from_slice(device.as_bytes());
    ChallengeAnswer {
        nonce: Blob(nonce.to_vec()),
        signature: Blob(seed.key_pair().sign(&message).to_vec()),
    }
}

#[tokio::test]
async fn break_glass_proves_the_key_for_one_access_token() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();

    // No key yet: no challenge.
    let cy = Account::new(&server, "cy").await;
    expect_error(
        cy.post("/recovery/challenge", &json!({})).await,
        404,
        ErrorCode::RecoveryNotSetUp,
    )
    .await;

    let ada = first_holder(&server, "ada", &seed).await;
    expect_error(
        cy.get("/recovery/holders").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;

    // A wrong key's signature is refused, and uses up the nonce.
    let nonce = challenge(&cy).await;
    let wrong = answer(&RecoverySeed::generate(), &nonce, cy.session.device_id);
    expect_error(
        cy.post("/recovery/challenge/answer", &wrong).await,
        400,
        ErrorCode::StatementInvalid,
    )
    .await;
    let right = answer(&seed, &nonce, cy.session.device_id);
    expect_error(
        cy.post("/recovery/challenge/answer", &right).await,
        400,
        ErrorCode::StatementInvalid,
    )
    .await;
    assert!(rows(&server, "recovery.break_glass_used").await.is_empty());

    // Signed for another device: refused.
    let nonce = challenge(&cy).await;
    let elsewhere = answer(&seed, &nonce, Uuid::new_v4());
    expect_error(
        cy.post("/recovery/challenge/answer", &elsewhere).await,
        400,
        ErrorCode::StatementInvalid,
    )
    .await;

    // A nonce issued to another device: refused.
    let ada_nonce = challenge(&ada).await;
    let stolen = answer(&seed, &ada_nonce, cy.session.device_id);
    expect_error(
        cy.post("/recovery/challenge/answer", &stolen).await,
        400,
        ErrorCode::StatementInvalid,
    )
    .await;

    // The right answer opens the holder endpoints for this token.
    let nonce = challenge(&cy).await;
    let resp = cy
        .post(
            "/recovery/challenge/answer",
            &answer(&seed, &nonce, cy.session.device_id),
        )
        .await;
    assert_eq!(resp.status(), 204);
    let used = rows(&server, "recovery.break_glass_used").await;
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].actor_kind, "user");
    assert_eq!(used[0].actor_id, Some(cy.id()));
    assert_eq!(used[0].actor_name.as_deref(), Some("cy"));
    assert_eq!(used[0].ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(used[0].device_id, Some(cy.session.device_id));
    let key_id: i64 = server
        .state
        .db()
        .run(|conn| store::recovery::current_key(conn))
        .await
        .unwrap()
        .unwrap()
        .id;
    assert_eq!(used[0].details, format!(r#"{{"key_id":{key_id}}}"#));
    assert_eq!(holders(&cy).await.len(), 1);
    // Not the seed: a break-glass session has no copy.
    expect_error(
        cy.get("/recovery/seed").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;

    // It can share with a waiting holder; the event says it came through
    // the recovery key.
    let bob = Account::new(&server, "bob").await;
    set_flag(&server, bob.id(), true).await;
    assert_eq!(share(&cy, &bob, &seed).await.status(), 204);
    let confirmed = rows(&server, "recovery.holder_confirmed").await;
    assert_eq!(confirmed.len(), 1);
    assert_eq!(confirmed[0].actor_kind, "recovery");
    assert_eq!(confirmed[0].actor_id, Some(cy.id()));

    // Another sign-in of the same user has no proof.
    let cy_user = halo_server::testing::TestUser {
        id: cy.id(),
        username: "cy".into(),
        password: "password-1".into(),
        totp_secret: server_totp_secret(&server, cy.id()).await,
    };
    let other = sign_in(&server, &cy_user).await;
    let resp = client()
        .get(server.api("/recovery/holders"))
        .bearer_auth(&other.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 403, ErrorCode::NotRecoveryAdmin).await;

    // After the token expires, the refreshed token has no proof either.
    server.clock.advance(3601);
    expect_error(
        cy.get("/recovery/holders").await,
        401,
        ErrorCode::Unauthorized,
    )
    .await;
    let resp = client()
        .post(server.api("/auth/refresh"))
        .json(&json!({ "refresh": cy.session.refresh }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let refreshed: RefreshResponse = resp.json().await.unwrap();
    let resp = client()
        .get(server.api("/recovery/holders"))
        .bearer_auth(&refreshed.access)
        .send()
        .await
        .unwrap();
    expect_error(resp, 403, ErrorCode::NotRecoveryAdmin).await;
}

/// The TOTP secret the server stored for `user`.
async fn server_totp_secret(server: &TestServer, user: Uuid) -> halo_server_auth::TotpSecret {
    let secrets = server
        .state
        .db()
        .run(move |conn| store::user_secrets(conn, user))
        .await
        .unwrap()
        .unwrap();
    halo_server_auth::TotpSecret::from_bytes(secrets.totp_secret.unwrap()).unwrap()
}

#[tokio::test]
async fn a_break_glass_session_can_replace_the_key() {
    let server = TestServer::start().await;
    let first = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &first).await;
    let cy = Account::new(&server, "cy").await;
    let nonce = challenge(&cy).await;
    let resp = cy
        .post(
            "/recovery/challenge/answer",
            &answer(&first, &nonce, cy.session.device_id),
        )
        .await;
    assert_eq!(resp.status(), 204);
    let second = RecoverySeed::generate();
    let body = successor_body(&first, &second, &first, &[&ada]);
    assert_eq!(cy.post("/recovery/successor", &body).await.status(), 200);
    let replaced = rows(&server, "recovery.key_replaced").await;
    assert_eq!(replaced[0].actor_kind, "recovery");
    // The proof was for the old key: it no longer opens anything.
    expect_error(
        cy.get("/recovery/holders").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    assert_eq!(
        my_seed(&ada).await.recovery_key_created_at,
        server.state.now()
    );
}

#[tokio::test]
async fn unflagging_a_holder_removes_access_and_suggests_replacing() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    set_flag(&server, bob.id(), true).await;
    assert_eq!(share(&ada, &bob, &seed).await.status(), 204);
    assert_eq!(holders(&bob).await.len(), 2);

    let consider = |server: &TestServer| {
        let db = server.state.db().clone();
        async move {
            db.run(|conn| store::recovery::consider_replacing(conn))
                .await
                .unwrap()
        }
    };
    assert!(!consider(&server).await);

    set_flag(&server, bob.id(), false).await;
    expect_error(
        bob.get("/recovery/holders").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    expect_error(
        bob.get("/recovery/seed").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    assert_eq!(holders(&ada).await.len(), 1);
    assert!(consider(&server).await);
    let revoked = rows(&server, "user.recovery_admin_revoked").await;
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].actor_kind, "cli");
    let removed = rows(&server, "recovery.holder_removed").await;
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].target_id, Some(bob.id()));

    // Replacing the key clears the suggestion.
    let second = RecoverySeed::generate();
    let body = successor_body(&seed, &second, &seed, &[&ada]);
    assert_eq!(ada.post("/recovery/successor", &body).await.status(), 200);
    assert!(!consider(&server).await);

    // Making someone a holder needs a key pair.
    let dan = server.add_user("dan", "password-1").await;
    let err = admin::change_recovery_admin(&server.state, &AuditActor::cli(), dan.id, true)
        .await
        .unwrap_err();
    assert!(matches!(err, admin::AdminError::NoKeyPair), "{err:?}");
    let granted = rows(&server, "user.recovery_admin_granted").await;
    assert_eq!(granted.len(), 2);
}

#[tokio::test]
async fn holders_endpoints_need_a_key() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    set_flag(&server, ada.id(), true).await;
    expect_error(
        ada.get("/recovery/holders").await,
        404,
        ErrorCode::RecoveryNotSetUp,
    )
    .await;
    expect_error(
        ada.get("/recovery/seed").await,
        404,
        ErrorCode::RecoveryNotSetUp,
    )
    .await;
}

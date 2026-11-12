//! Recovery requests (spec §5.2–§5.3, §7.3): `/me/recovery-request`,
//! `/recovery/requests`, approval with a signed `key_reset`, deny,
//! `/me/keypair/recovery` and `/users/{id}/key-reset`.

mod common;

use std::collections::HashSet;

use common::shared::{grant_keys, next_event, open_stream, Account};
use common::{client, expect_error, keys_for, log_keys, sign_in};
use halo_core_vault::{seal_recovery_seed, RecoverySeed, UserKeyPair};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store;
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    ApproveRequest, Blob, ErrorCode, KeyPair, MyRecoveryRequest, OpenRequest, PutRecoveryKey,
    RecoveryKeyUpdate, RecoveryRequestBody, RefreshRequest, RefreshResponse, RequestState,
    RequestVault, RequestVaultState, ShareSeed, SignInResponse, SignOutReason, StreamEvent,
};
use halo_vault_log::{KeyResetStatement, PublicKeys};
use uuid::Uuid;

const WEEK: i64 = 7 * 86_400;

/// Flags `user` as a Recovery admin, as the CLI would.
async fn set_flag(server: &TestServer, user: Uuid) {
    admin::change_recovery_admin(&server.state, &AuditActor::cli(), user, true)
        .await
        .unwrap();
}

/// A flagged account that set up the server's key with `seed`.
async fn first_holder(server: &TestServer, name: &str, seed: &RecoverySeed) -> Account {
    let account = Account::new(server, name).await;
    set_flag(server, account.id()).await;
    let public = seed.key_pair().public();
    let body = PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: Blob(seal_recovery_seed(&account.keys.public(), account.id(), seed).unwrap()),
    };
    assert_eq!(account.put("/recovery/key", &body).await.status(), 201);
    account
}

/// A user with two signed-in devices ("Test Mac" both) and a key pair.
struct TwoDevices {
    user: TestUser,
    main: Account,
    other: SignInResponse,
}

async fn two_devices(server: &TestServer, name: &str) -> TwoDevices {
    let user = server.add_user(name, "password-1").await;
    let first = sign_in(server, &user).await;
    let other = sign_in(server, &user).await;
    let main = Account::adopt(server, name, first, true).await;
    TwoDevices { user, main, other }
}

/// Fresh keys for a request, unrelated to the account's own.
fn new_keys() -> UserKeyPair {
    keys_for(Uuid::new_v4())
}

fn body(keys: &UserKeyPair) -> RecoveryRequestBody {
    let public = keys.public();
    RecoveryRequestBody {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        wrapped_by_passphrase: Blob(vec![21; 100]),
        wrapped_by_recovery: Blob(vec![22; 100]),
    }
}

async fn create(account: &Account, keys: &UserKeyPair) -> MyRecoveryRequest {
    let resp = account.post("/me/recovery-request", &body(keys)).await;
    assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
    resp.json().await.unwrap()
}

async fn mine(account: &Account) -> MyRecoveryRequest {
    let resp = account.get("/me/recovery-request").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

async fn open_requests(holder: &Account) -> Vec<OpenRequest> {
    let resp = holder.get("/recovery/requests").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

/// A `key_reset` statement signed by `signer`.
fn statement(
    signer: &RecoverySeed,
    request_id: Uuid,
    user_id: Uuid,
    old: PublicKeys,
    new: PublicKeys,
) -> Blob {
    let st = KeyResetStatement {
        request_id,
        user_id,
        old,
        new,
        time: 1_700_000_200,
    };
    let signature = signer.key_pair().sign(&st.signing_message());
    Blob(st.into_signed(signature).to_bytes())
}

async fn approve(holder: &Account, request: Uuid, statement: Blob) -> reqwest::Response {
    holder
        .post(
            &format!("/recovery/requests/{request}/approve"),
            &ApproveRequest { statement },
        )
        .await
}

async fn refresh(server: &TestServer, session: &SignInResponse) -> reqwest::Response {
    client()
        .post(server.api("/auth/refresh"))
        .json(&RefreshRequest {
            refresh: session.refresh.clone(),
        })
        .send()
        .await
        .unwrap()
}

/// Renews the account's access token (after the clock moved on).
async fn renew(server: &TestServer, account: &mut Account) {
    let resp = refresh(server, &account.session).await;
    assert_eq!(resp.status(), 200);
    let renewed: RefreshResponse = resp.json().await.unwrap();
    account.session.access = renewed.access;
    account.session.refresh = renewed.refresh;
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

async fn assert_chain(server: &TestServer) {
    let verified = server
        .state
        .db()
        .run(|conn| audit_store::verify(conn))
        .await
        .unwrap();
    assert!(
        matches!(verified, Verification::Intact { .. }),
        "{verified:?}"
    );
}

async fn sql_count(server: &TestServer, sql: &'static str, id: Uuid) -> i64 {
    server
        .state
        .db()
        .run(move |conn| -> Result<i64, halo_server::StoreError> {
            Ok(conn.query_row(sql, [id], |row| row.get(0))?)
        })
        .await
        .unwrap()
}

async fn set_recovery_on(server: &TestServer, vault: Uuid) {
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute("UPDATE vaults SET recovery = 'on' WHERE id = ?1", [vault])?;
            Ok(())
        })
        .await
        .unwrap();
}

/// An overlay record owned by `user` in `vault`.
async fn add_overlay(server: &TestServer, vault: Uuid, user: Uuid) {
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute(
                "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted,
                                      updated_at, owner_id, key_id)
                 VALUES (?1, ?2, 'overlay', 1,
                         (SELECT COALESCE(MAX(seq), 0) + 1000 FROM records), x'0102', 0, 0, ?3, 1)",
                rusqlite::params![vault, format!("overlay-{user}"), user],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// Every event that arrives until the stream goes quiet.
async fn drain(socket: &mut common::shared::Socket) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(500), next_event(socket)).await
    {
        events.push(event);
    }
    events
}

#[tokio::test]
async fn a_request_is_made_once_and_can_be_cancelled() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let mut holder_stream = open_stream(&server, &ada.session).await;
    let user = server.add_user("bob", "password-1").await;
    let bob = Account::adopt(&server, "bob", sign_in(&server, &user).await, true).await;
    let keys = new_keys();

    // Validation first.
    let mut short = body(&keys);
    short.public_ed25519 = Blob(vec![1; 31]);
    expect_error(
        bob.post("/me/recovery-request", &short).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let mut empty = body(&keys);
    empty.wrapped_by_recovery = Blob(Vec::new());
    expect_error(
        bob.post("/me/recovery-request", &empty).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    expect_error(
        bob.get("/me/recovery-request").await,
        404,
        ErrorCode::NoRequest,
    )
    .await;

    let made = create(&bob, &keys).await;
    assert_eq!(made.state, RequestState::Open);
    assert_eq!(made.created_at, server.state.now());
    assert_eq!(made.expires_at, made.created_at + WEEK);
    assert!(made.vaults.is_empty());
    assert_eq!(mine(&bob).await, made);
    assert_eq!(
        next_event(&mut holder_stream).await,
        Some(StreamEvent::RecoveryRequests {
            recovery_requests: 1
        })
    );

    // One open request per user; the old key pair stays live meanwhile.
    expect_error(
        bob.post("/me/recovery-request", &body(&new_keys())).await,
        409,
        ErrorCode::RequestPending,
    )
    .await;
    assert_eq!(bob.get("/me/keypair").await.status(), 200);

    // Sign-in says a request is open.
    let session = sign_in(&server, &user).await;
    assert_eq!(session.recovery_request, Some(RequestState::Open));
    assert!(!session.keys_reset);
    assert!(session.has_keypair);

    let created = rows(&server, "recovery.request_created").await;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].actor_kind, "user");
    assert_eq!(created[0].actor_id, Some(bob.id()));
    assert_eq!(created[0].target_id, Some(bob.id()));
    assert_eq!(created[0].device_id, Some(bob.session.device_id));
    assert!(created[0].details.contains(&made.id.to_string()));
    assert!(!created[0].details.contains("wrapped"));

    // Cancel.
    assert_eq!(bob.delete("/me/recovery-request").await.status(), 204);
    assert_eq!(mine(&bob).await.state, RequestState::Cancelled);
    expect_error(
        bob.delete("/me/recovery-request").await,
        404,
        ErrorCode::NoRequest,
    )
    .await;
    let cancelled = rows(&server, "recovery.request_cancelled").await;
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].actor_id, Some(bob.id()));
    assert_eq!(
        next_event(&mut holder_stream).await,
        Some(StreamEvent::RecoveryRequests {
            recovery_requests: 0
        })
    );
    let session = sign_in(&server, &user).await;
    assert_eq!(session.recovery_request, Some(RequestState::Cancelled));

    // A new one may follow.
    let again = create(&bob, &new_keys()).await;
    assert_ne!(again.id, made.id);

    // Without a key pair there is nothing to recover: set one up instead.
    let cy = server.add_user("cy", "password-1").await;
    let cy_session = sign_in(&server, &cy).await;
    let resp = client()
        .post(server.api("/me/recovery-request"))
        .bearer_auth(&cy_session.access)
        .json(&body(&new_keys()))
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
    assert_chain(&server).await;
}

#[tokio::test]
async fn requests_expire_after_seven_days() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let mut ada = first_holder(&server, "ada", &seed).await;
    let mut bob = Account::new(&server, "bob").await;
    let keys = new_keys();
    let made = create(&bob, &keys).await;

    server.clock.advance(WEEK + 1);
    renew(&server, &mut bob).await;
    renew(&server, &mut ada).await;
    let seen = mine(&bob).await;
    assert_eq!(seen.state, RequestState::Expired);
    let expired = rows(&server, "recovery.request_expired").await;
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].actor_kind, "system");
    assert_eq!(expired[0].actor_id, None);
    assert_eq!(expired[0].target_id, Some(bob.id()));
    assert!(expired[0].details.contains(&made.id.to_string()));
    // Reading again writes nothing more.
    mine(&bob).await;
    assert_eq!(rows(&server, "recovery.request_expired").await.len(), 1);
    assert!(open_requests(&ada).await.is_empty());

    // A new request; this one expires on the holder's path instead.
    let next = create(&bob, &new_keys()).await;
    server.clock.advance(WEEK + 1);
    renew(&server, &mut bob).await;
    renew(&server, &mut ada).await;
    let old = log_keys(&bob.keys);
    let st = statement(&seed, next.id, bob.id(), old, log_keys(&keys));
    expect_error(
        approve(&ada, next.id, st).await,
        404,
        ErrorCode::RequestExpired,
    )
    .await;
    assert_eq!(rows(&server, "recovery.request_expired").await.len(), 2);
    assert_eq!(mine(&bob).await.state, RequestState::Expired);
    assert!(rows(&server, "recovery.request_approved").await.is_empty());
    assert_chain(&server).await;
}

#[tokio::test]
async fn holders_list_open_requests_with_vault_counts() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    let (on, off) = (Uuid::new_v4(), Uuid::new_v4());
    for vault in [on, off] {
        ada.create_vault(&server, vault).await;
        ada.append_ok(
            vault,
            ada.add_body(
                vault,
                &bob,
                halo_vault_log::Role::Editor,
                halo_vault_log::Scope::All,
            ),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await;
    }
    set_recovery_on(&server, on).await;
    let keys = new_keys();
    let made = create(&bob, &keys).await;

    let list = open_requests(&ada).await;
    assert_eq!(list.len(), 1);
    let open = &list[0];
    assert_eq!(open.id, made.id);
    assert_eq!((open.user_id, open.username.as_str()), (bob.id(), "bob"));
    assert_eq!(open.created_at, made.created_at);
    assert_eq!(open.expires_at, made.expires_at);
    assert_eq!(open.device_name.as_deref(), Some("Test Mac"));
    assert_eq!(open.ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(open.public_x25519.as_bytes(), keys.public().x25519);
    assert_eq!(open.public_ed25519.as_bytes(), keys.public().ed25519);
    let old = bob.keys.public();
    assert_eq!(
        open.old_public_x25519.as_ref().map(Blob::as_bytes),
        Some(&old.x25519[..])
    );
    assert_eq!(
        open.old_public_ed25519.as_ref().map(Blob::as_bytes),
        Some(&old.ed25519[..])
    );
    assert_eq!((open.recoverable_vaults, open.manager_vaults), (1, 1));

    // Only holders see them.
    let cy = Account::new(&server, "cy").await;
    expect_error(
        cy.get("/recovery/requests").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    expect_error(
        cy.post(&format!("/recovery/requests/{}/deny", made.id), &())
            .await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
}

#[tokio::test]
async fn approval_swaps_the_keys_and_signs_out_the_other_devices() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let TwoDevices {
        user,
        main: bob,
        other,
    } = two_devices(&server, "bob").await;

    // Bob is a confirmed holder too.
    set_flag(&server, bob.id()).await;
    let share = ShareSeed {
        sealed_seed: Blob(seal_recovery_seed(&bob.keys.public(), bob.id(), &seed).unwrap()),
    };
    assert_eq!(
        ada.put(&format!("/recovery/holders/{}", bob.id()), &share)
            .await
            .status(),
        204
    );

    // Bob is in a recoverable vault and one only a Manager can fix.
    let (on, off) = (Uuid::new_v4(), Uuid::new_v4());
    for vault in [on, off] {
        ada.create_vault(&server, vault).await;
        ada.append_ok(
            vault,
            ada.add_body(
                vault,
                &bob,
                halo_vault_log::Role::Editor,
                halo_vault_log::Scope::All,
            ),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await;
        add_overlay(&server, vault, bob.id()).await;
    }
    add_overlay(&server, on, ada.id()).await;
    set_recovery_on(&server, on).await;

    let keys = new_keys();
    let made = create(&bob, &keys).await;
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;
    let mut other_stream = open_stream(&server, &other).await;

    // Bob can't approve his own request, even holding the key.
    let old = log_keys(&bob.keys);
    let new = log_keys(&keys);
    let st = statement(&seed, made.id, bob.id(), old, new);
    expect_error(
        approve(&bob, made.id, st.clone()).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;

    let resp = approve(&ada, made.id, st.clone()).await;
    assert_eq!(resp.status(), 204, "{:?}", resp.text().await);

    // Streams: the other device is signed out; bob hears the decision; ada
    // hears of the open count, the waiting holder and both vaults.
    assert_eq!(
        next_event(&mut other_stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    assert_eq!(
        next_event(&mut bob_stream).await,
        Some(StreamEvent::RecoveryRequest {
            recovery_request: RequestState::Approved
        })
    );
    let heard: HashSet<String> = drain(&mut ada_stream)
        .await
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    for expected in [
        StreamEvent::RecoveryRequests {
            recovery_requests: 0,
        },
        StreamEvent::PendingRecovers {
            pending_recovers: on,
        },
        StreamEvent::PendingRecovers {
            pending_recovers: off,
        },
    ] {
        assert!(
            heard.contains(&serde_json::to_string(&expected).unwrap()),
            "{expected:?} not in {heard:?}"
        );
    }

    // The new keys are served; the old wraps are gone.
    let resp = bob.get("/me/keypair").await;
    assert_eq!(resp.status(), 200);
    let pair: KeyPair = resp.json().await.unwrap();
    assert_eq!(pair.public_x25519.as_bytes(), keys.public().x25519);
    assert_eq!(pair.public_ed25519.as_bytes(), keys.public().ed25519);
    assert_eq!(pair.wrapped_by_passphrase.as_bytes(), &[21; 100][..]);
    assert_eq!(pair.wrapped_by_recovery.as_bytes(), &[22; 100][..]);

    // The other device is out; the requesting one still works.
    expect_error(
        refresh(&server, &other).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;
    let resp = refresh(&server, &bob.session).await;
    assert_eq!(resp.status(), 200);
    let renewed: RefreshResponse = resp.json().await.unwrap();
    assert!(!renewed.keys_reset);
    assert_eq!(renewed.recovery_request, Some(RequestState::Approved));

    // Overlays under the lost key are gone (only bob's).
    assert_eq!(
        sql_count(
            &server,
            "SELECT COUNT(*) FROM records WHERE owner_id = ?1 AND rtype = 'overlay'",
            bob.id()
        )
        .await,
        0
    );
    assert_eq!(
        sql_count(
            &server,
            "SELECT COUNT(*) FROM records WHERE owner_id = ?1 AND rtype = 'overlay'",
            ada.id()
        )
        .await,
        1
    );

    // A pending recover per vault; the request lists them.
    assert_eq!(
        sql_count(
            &server,
            "SELECT COUNT(*) FROM pending_recovers WHERE user_id = ?1",
            bob.id()
        )
        .await,
        2
    );
    let seen =
        mine(&Account::adopt(&server, "bob", renewed_session(&bob, &renewed), false).await).await;
    assert_eq!(seen.state, RequestState::Approved);
    let mut expected = vec![
        RequestVault {
            vault_id: on,
            state: RequestVaultState::WaitingForHolder,
        },
        RequestVault {
            vault_id: off,
            state: RequestVaultState::WaitingForManager,
        },
    ];
    expected.sort_by_key(|v| v.vault_id);
    let mut got = seen.vaults.clone();
    got.sort_by_key(|v| v.vault_id);
    assert_eq!(got, expected);

    // Bob's copy of the recovery key was under the lost key: he waits again.
    let state = server
        .state
        .db()
        .run(move |conn| store::recovery::holder_state(conn, user.id))
        .await
        .unwrap();
    assert_eq!(state, Some(store::recovery::HolderState::Waiting));
    let waiting = rows(&server, "recovery.holder_waiting").await;
    let waiting: Vec<_> = waiting
        .iter()
        .filter(|r| r.target_id == Some(bob.id()) && r.details.contains("keys_reset"))
        .collect();
    assert_eq!(waiting.len(), 1, "flagging wrote the other one");
    assert_eq!(waiting[0].actor_kind, "recovery");
    let consider = server
        .state
        .db()
        .run(|conn| store::recovery::consider_replacing(conn))
        .await
        .unwrap();
    assert!(consider, "a lost device may still hold bob's copy");

    // Anyone can fetch the statement; there is none for ada.
    let resp = ada.get(&format!("/users/{}/key-reset", bob.id())).await;
    assert_eq!(resp.status(), 200);
    let served: ApproveRequest = resp.json().await.unwrap();
    assert_eq!(served.statement, st);
    expect_error(
        bob.get(&format!("/users/{}/key-reset", ada.id())).await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    // Events: approved by ada through the recovery key; one revoke.
    let approved = rows(&server, "recovery.request_approved").await;
    assert_eq!(approved.len(), 1);
    assert_eq!(approved[0].actor_kind, "recovery");
    assert_eq!(approved[0].actor_id, Some(ada.id()));
    assert_eq!(approved[0].target_id, Some(bob.id()));
    assert!(approved[0].details.contains(&made.id.to_string()));
    let revoked: Vec<_> = rows(&server, "device.revoked")
        .await
        .into_iter()
        .filter(|r| r.target_id == Some(bob.id()))
        .collect();
    assert_eq!(revoked.len(), 1);
    assert!(revoked[0].details.contains(&other.device_id.to_string()));
    assert_eq!(revoked[0].actor_kind, "recovery");

    // Approving again finds no open request.
    expect_error(approve(&ada, made.id, st).await, 404, ErrorCode::NoRequest).await;
    // Bob, still flagged, hears that a holder (he) waits.
    assert_eq!(
        drain(&mut bob_stream).await,
        vec![StreamEvent::RecoveryHolders {
            recovery_holders: 1
        }]
    );
    assert_chain(&server).await;
}

fn renewed_session(account: &Account, renewed: &RefreshResponse) -> SignInResponse {
    let mut session = account.session.clone();
    session.access = renewed.access.clone();
    session.refresh = renewed.refresh.clone();
    session
}

#[tokio::test]
async fn approval_needs_a_valid_statement_from_a_holder() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    let keys = new_keys();
    let made = create(&bob, &keys).await;
    let (old, new) = (log_keys(&bob.keys), log_keys(&keys));

    let other = RecoverySeed::generate();
    let wrong_keys = log_keys(&new_keys());
    let bad = [
        statement(&other, made.id, bob.id(), old, new),
        statement(&seed, Uuid::new_v4(), bob.id(), old, new),
        statement(&seed, made.id, ada.id(), old, new),
        statement(&seed, made.id, bob.id(), old, wrong_keys),
        statement(&seed, made.id, bob.id(), wrong_keys, new),
        Blob(vec![1, 2, 3]),
    ];
    for st in bad {
        expect_error(
            approve(&ada, made.id, st).await,
            400,
            ErrorCode::StatementInvalid,
        )
        .await;
    }
    // A non-holder, even with a right statement.
    let cy = Account::new(&server, "cy").await;
    let good = statement(&seed, made.id, bob.id(), old, new);
    expect_error(
        approve(&cy, made.id, good.clone()).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    expect_error(
        approve(&ada, Uuid::new_v4(), good).await,
        404,
        ErrorCode::NoRequest,
    )
    .await;

    assert_eq!(mine(&bob).await.state, RequestState::Open);
    assert!(rows(&server, "recovery.request_approved").await.is_empty());
    assert_eq!(bob.get("/me/keypair").await.status(), 200);
    let pair: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    assert_eq!(pair.public_x25519.as_bytes(), bob.keys.public().x25519);
}

#[tokio::test]
async fn a_holder_denies_a_request() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    let keys = new_keys();
    let made = create(&bob, &keys).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;

    let resp = ada
        .post(&format!("/recovery/requests/{}/deny", made.id), &())
        .await;
    assert_eq!(resp.status(), 204);
    assert_eq!(
        next_event(&mut bob_stream).await,
        Some(StreamEvent::RecoveryRequest {
            recovery_request: RequestState::Denied
        })
    );
    assert_eq!(mine(&bob).await.state, RequestState::Denied);
    let denied = rows(&server, "recovery.request_denied").await;
    assert_eq!(denied.len(), 1);
    assert_eq!(denied[0].actor_kind, "user");
    assert_eq!(denied[0].actor_id, Some(ada.id()));
    assert_eq!(denied[0].target_id, Some(bob.id()));

    let st = statement(
        &seed,
        made.id,
        bob.id(),
        log_keys(&bob.keys),
        log_keys(&keys),
    );
    expect_error(approve(&ada, made.id, st).await, 404, ErrorCode::NoRequest).await;
    expect_error(
        ada.post(&format!("/recovery/requests/{}/deny", made.id), &())
            .await,
        404,
        ErrorCode::NoRequest,
    )
    .await;
    let pair: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    assert_eq!(pair.public_x25519.as_bytes(), bob.keys.public().x25519);
    assert_chain(&server).await;
}

#[tokio::test]
async fn a_new_recovery_key_wrap_replaces_only_that_wrap() {
    let server = TestServer::start().await;
    let bob = Account::new(&server, "bob").await;
    let before: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    let resp = bob
        .post(
            "/me/keypair/recovery",
            &RecoveryKeyUpdate {
                wrapped_by_recovery: Blob(vec![9; 80]),
            },
        )
        .await;
    assert_eq!(resp.status(), 204);
    let after: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    assert_eq!(after.wrapped_by_recovery.as_bytes(), &[9; 80][..]);
    assert_eq!(after.wrapped_by_passphrase, before.wrapped_by_passphrase);
    assert_eq!(after.public_x25519, before.public_x25519);
    let changed = rows(&server, "recovery_key.changed").await;
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].actor_id, Some(bob.id()));
    assert_eq!(changed[0].device_id, Some(bob.session.device_id));

    expect_error(
        bob.post(
            "/me/keypair/recovery",
            &RecoveryKeyUpdate {
                wrapped_by_recovery: Blob(Vec::new()),
            },
        )
        .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;

    let cy = server.add_user("cy", "password-1").await;
    let cy_session = sign_in(&server, &cy).await;
    let resp = client()
        .post(server.api("/me/keypair/recovery"))
        .bearer_auth(&cy_session.access)
        .json(&RecoveryKeyUpdate {
            wrapped_by_recovery: Blob(vec![9; 80]),
        })
        .send()
        .await
        .unwrap();
    expect_error(resp, 404, ErrorCode::NotFound).await;
    assert_eq!(rows(&server, "recovery_key.changed").await.len(), 1);
    assert_chain(&server).await;
}

#[tokio::test]
async fn after_an_admin_reset_a_request_carries_the_kept_public_keys() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let user = server.add_user("bob", "password-1").await;
    let bob = Account::adopt(&server, "bob", sign_in(&server, &user).await, true).await;
    let old = log_keys(&bob.keys);

    admin::reset_keys(&server.state, &AuditActor::cli(), bob.id())
        .await
        .unwrap();
    expect_error(
        refresh(&server, &bob.session).await,
        401,
        ErrorCode::DeviceRevoked,
    )
    .await;

    let session = sign_in(&server, &user).await;
    assert!(session.keys_reset);
    assert!(!session.has_keypair);
    let bob = Account::adopt(&server, "bob", session, false).await;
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
    expect_error(
        bob.post(
            "/me/keypair/recovery",
            &RecoveryKeyUpdate {
                wrapped_by_recovery: Blob(vec![9; 80]),
            },
        )
        .await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    let keys = new_keys();
    let made = create(&bob, &keys).await;
    let list = open_requests(&ada).await;
    assert_eq!(
        list[0].old_public_x25519.as_ref().map(Blob::as_bytes),
        Some(&old.x25519[..])
    );
    let st = statement(&seed, made.id, bob.id(), old, log_keys(&keys));
    assert_eq!(approve(&ada, made.id, st).await.status(), 204);
    let pair: KeyPair = bob.get("/me/keypair").await.json().await.unwrap();
    assert_eq!(pair.public_x25519.as_bytes(), keys.public().x25519);
    let session = sign_in(&server, &user).await;
    assert!(!session.keys_reset);
    assert!(session.has_keypair);
    let reset = rows(&server, "user.keys_reset").await;
    assert_eq!(reset.len(), 1);
    assert_eq!(reset[0].actor_kind, "cli");
    assert_eq!(reset[0].target_id, Some(bob.id()));
    assert_chain(&server).await;
}

#[tokio::test]
async fn the_nightly_job_expires_overdue_requests() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = Account::new(&server, "bob").await;
    let made = create(&bob, &new_keys()).await;
    let mut holder_stream = open_stream(&server, &ada.session).await;

    // Not yet due: nothing happens.
    halo_server::backup::nightly_run(&server.state).await;
    assert!(rows(&server, "recovery.request_expired").await.is_empty());

    server.clock.advance(WEEK);
    halo_server::backup::nightly_run(&server.state).await;
    let expired = rows(&server, "recovery.request_expired").await;
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].actor_kind, "system");
    assert!(expired[0].details.contains(&made.id.to_string()));
    assert_eq!(
        next_event(&mut holder_stream).await,
        Some(StreamEvent::RecoveryRequests {
            recovery_requests: 0
        })
    );
    assert_chain(&server).await;
}

#[tokio::test]
async fn an_admin_reset_denies_the_open_request() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let user = server.add_user("bob", "password-1").await;
    let bob = Account::adopt(&server, "bob", sign_in(&server, &user).await, true).await;
    let keys = new_keys();
    // Filed, say, from the stolen device.
    let made = create(&bob, &keys).await;
    let mut holder_stream = open_stream(&server, &ada.session).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;

    admin::reset_keys(&server.state, &AuditActor::cli(), bob.id())
        .await
        .unwrap();
    // The sign-out goes ahead of anything queued; the next sign-in says
    // the request was denied (below).
    assert_eq!(
        next_event(&mut bob_stream).await,
        Some(StreamEvent::SignedOut {
            signed_out: SignOutReason::Revoked
        })
    );
    assert_eq!(
        next_event(&mut holder_stream).await,
        Some(StreamEvent::RecoveryRequests {
            recovery_requests: 0
        })
    );
    let denied = rows(&server, "recovery.request_denied").await;
    assert_eq!(denied.len(), 1);
    assert_eq!(denied[0].actor_kind, "cli");
    assert_eq!(denied[0].target_id, Some(bob.id()));
    assert!(denied[0].details.contains("\"reason\":\"keys_reset\""));
    assert!(denied[0].details.contains(&made.id.to_string()));
    assert!(open_requests(&ada).await.is_empty());
    let st = statement(
        &seed,
        made.id,
        bob.id(),
        log_keys(&bob.keys),
        log_keys(&keys),
    );
    expect_error(approve(&ada, made.id, st).await, 404, ErrorCode::NoRequest).await;

    let session = sign_in(&server, &user).await;
    assert_eq!(session.recovery_request, Some(RequestState::Denied));
    let bob = Account::adopt(&server, "bob", session, false).await;
    assert_eq!(mine(&bob).await.state, RequestState::Denied);
    assert_chain(&server).await;
}

#[tokio::test]
async fn approval_is_refused_once_the_asking_device_is_out_or_the_user_disabled() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;

    // The asking device is signed out.
    let TwoDevices { main: bob, .. } = two_devices(&server, "bob").await;
    let keys = new_keys();
    let made = create(&bob, &keys).await;
    admin::revoke_device(&server.state, &AuditActor::cli(), bob.session.device_id)
        .await
        .unwrap();
    let list = open_requests(&ada).await;
    assert_eq!(list[0].device_name.as_deref(), Some("Device signed out"));
    let st = statement(
        &seed,
        made.id,
        bob.id(),
        log_keys(&bob.keys),
        log_keys(&keys),
    );
    let err = expect_error(approve(&ada, made.id, st).await, 403, ErrorCode::Forbidden).await;
    assert!(err.message.contains("signed out"), "{}", err.message);

    // The user is disabled.
    let cy = Account::new(&server, "cy").await;
    let cy_keys = new_keys();
    let cy_made = create(&cy, &cy_keys).await;
    admin::set_disabled(&server.state, &AuditActor::cli(), cy.id(), true)
        .await
        .unwrap();
    let st = statement(
        &seed,
        cy_made.id,
        cy.id(),
        log_keys(&cy.keys),
        log_keys(&cy_keys),
    );
    expect_error(
        approve(&ada, cy_made.id, st).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;

    assert_eq!(open_requests(&ada).await.len(), 2);
    assert!(rows(&server, "recovery.request_approved").await.is_empty());
    assert_chain(&server).await;
}

#[tokio::test]
async fn a_refresh_that_expires_a_request_tells_the_holders() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let mut bob = Account::new(&server, "bob").await;
    create(&bob, &new_keys()).await;
    let mut holder_stream = open_stream(&server, &ada.session).await;

    server.clock.advance(WEEK + 1);
    renew(&server, &mut bob).await;
    assert_eq!(
        next_event(&mut holder_stream).await,
        Some(StreamEvent::RecoveryRequests {
            recovery_requests: 0
        })
    );
    assert_eq!(rows(&server, "recovery.request_expired").await.len(), 1);
}

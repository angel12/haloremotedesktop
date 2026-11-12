//! Recovery inside vaults (spec §4.4–§4.5, §5.4–§5.5, §7.2–§7.3): escrow
//! with `recovery_on` and in rotation commits, `recovery_off`, Manager- and
//! recovery-signed `recover` entries checked against approved pending
//! recovers, the holder endpoints (`/recovery/pending`,
//! `/recovery/vaults/{v}/material`, `/recovery/vaults/{v}/recover`),
//! `/vaults/{v}/pending-recovers`, `PUT /vaults/{v}/escrow`, and what the
//! web admin shows.

mod common;

use std::collections::HashSet;

use common::shared::{grant_keys, next_event, open_stream, Account, Socket};
use common::{expect_error, keys_for, log_keys, sign_entry};
use halo_core_vault::{
    open_escrow_cak, open_escrow_vault_key, seal_escrow_cak, seal_escrow_vault_key,
    seal_recovery_seed, RecoverySeed, UserKeyPair, VaultKey,
};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::store;
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::store::recovery::EscrowRow;
use halo_server::testing::TestServer;
use halo_server_api::{
    AppendLogRequest, AppendLogResponse, ApproveRequest, Blob, CommitRotationRequest, ErrorCode,
    Escrow, GrantKeys, ManagerPendingRecover, MyRecoveryRequest, PendingRecover, PostSuccessor,
    PushRequest, PushResponse, PushResult, PutEscrow, PutRecoveryKey, RecordIn, RecoverRequest,
    RecoveryMaterial, RecoveryRequestBody, RequestVaultState, Role as ApiRole, ScopeSummary,
    SealedCk, SealedSeed, StartRotationRequest, StartRotationResponse, StreamEvent,
};
use halo_vault_log::{
    EntryBody, KeyResetStatement, LogEntry, PublicKeys, Role, Scope, SuccessorStatement,
    RECOVERY_SIGNER,
};
use reqwest::Response;
use uuid::Uuid;

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// A flagged account that set up the server's key with `seed`.
async fn first_holder(server: &TestServer, name: &str, seed: &RecoverySeed) -> Account {
    let account = Account::new(server, name).await;
    admin::change_recovery_admin(&server.state, &AuditActor::cli(), account.id(), true)
        .await
        .unwrap();
    let public = seed.key_pair().public();
    let body = PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: Blob(seal_recovery_seed(&account.keys.public(), account.id(), seed).unwrap()),
    };
    assert_eq!(account.put("/recovery/key", &body).await.status(), 201);
    account
}

/// The recovery key's public keys as the log names them.
fn recovery_keys(seed: &RecoverySeed) -> PublicKeys {
    log_keys(&seed.key_pair())
}

/// The dummy vault key and CAK the tests escrow.
fn test_vk() -> VaultKey {
    VaultKey::from_bytes([41; 32])
}

fn test_cak() -> VaultKey {
    VaultKey::from_bytes([42; 32])
}

/// A real escrow of [`test_vk`] and [`test_cak`] sealed to `seed`.
fn escrow_for(seed: &RecoverySeed, vault: Uuid, key_id: u32, cak_key_id: u32) -> Escrow {
    let public = seed.key_pair().public();
    Escrow {
        key_id,
        cak_key_id,
        sealed_vk: Blob(seal_escrow_vault_key(&public, vault, &test_vk()).unwrap()),
        sealed_cak: Blob(seal_escrow_cak(&public, vault, &test_cak()).unwrap()),
    }
}

/// `POST /vaults/{v}/log` with an escrow.
async fn post_escrowed(
    account: &Account,
    vault: Uuid,
    entry: &LogEntry,
    escrow: Option<Escrow>,
) -> Response {
    account
        .post(
            &format!("/vaults/{vault}/log"),
            &AppendLogRequest {
                entry: Blob(entry.to_bytes().to_vec()),
                grant: None,
                escrow,
            },
        )
        .await
}

/// Turns recovery on with `seed`'s key and an escrow at the vault's keys.
async fn turn_on(account: &Account, vault: Uuid, seed: &RecoverySeed) -> AppendLogResponse {
    let state = account.state(vault).await;
    let entry = account
        .entry(
            vault,
            EntryBody::RecoveryOn {
                keys: recovery_keys(seed),
            },
        )
        .await;
    let escrow = escrow_for(seed, vault, state.key_id, state.cak_key_id);
    let resp = post_escrowed(account, vault, &entry, Some(escrow)).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    resp.json().await.unwrap()
}

async fn vault_recovery(server: &TestServer, vault: Uuid) -> String {
    server
        .state
        .db()
        .run(move |conn| -> Result<String, halo_server::StoreError> {
            Ok(
                conn.query_row("SELECT recovery FROM vaults WHERE id = ?1", [vault], |r| {
                    r.get(0)
                })?,
            )
        })
        .await
        .unwrap()
}

async fn escrow_row(server: &TestServer, vault: Uuid) -> Option<EscrowRow> {
    server
        .state
        .db()
        .run(move |conn| store::recovery::get_escrow(conn, vault))
        .await
        .unwrap()
}

async fn pending(server: &TestServer, vault: Uuid, user: Uuid) -> bool {
    server
        .state
        .db()
        .run(move |conn| store::recovery::get_pending_recover(conn, vault, user))
        .await
        .unwrap()
        .is_some()
}

async fn grant_of(server: &TestServer, vault: Uuid, user: Uuid) -> store::GrantRow {
    server
        .state
        .db()
        .run(move |conn| store::grant_for(conn, vault, user))
        .await
        .unwrap()
        .expect("a live grant")
}

/// The current recovery key's id.
async fn current_key_id(server: &TestServer) -> i64 {
    server
        .state
        .db()
        .run(|conn| store::recovery::current_key(conn))
        .await
        .unwrap()
        .unwrap()
        .id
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

/// Fresh keys for a recovery request.
fn new_keys() -> UserKeyPair {
    keys_for(Uuid::new_v4())
}

/// A `key_reset` statement signed by `seed`.
fn statement(
    seed: &RecoverySeed,
    request: Uuid,
    user: Uuid,
    old: PublicKeys,
    new: PublicKeys,
) -> Blob {
    let st = KeyResetStatement {
        request_id: request,
        user_id: user,
        old,
        new,
        time: 1_700_000_200,
    };
    let signature = seed.key_pair().sign(&st.signing_message());
    Blob(st.into_signed(signature).to_bytes())
}

/// `user` asks for recovery with fresh keys and `holder` approves it with a
/// statement from `seed`. Returns the new keys and the statement.
async fn recover_keys(
    holder: &Account,
    seed: &RecoverySeed,
    user: &Account,
) -> (UserKeyPair, Blob) {
    recover_keys_from(holder, seed, user, log_keys(&user.keys)).await
}

/// [`recover_keys`] for a user whose keys on the server are now `old`.
async fn recover_keys_from(
    holder: &Account,
    seed: &RecoverySeed,
    user: &Account,
    old: PublicKeys,
) -> (UserKeyPair, Blob) {
    let keys = new_keys();
    let public = keys.public();
    let resp = user
        .post(
            "/me/recovery-request",
            &RecoveryRequestBody {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                wrapped_by_passphrase: Blob(vec![21; 100]),
                wrapped_by_recovery: Blob(vec![22; 100]),
            },
        )
        .await;
    assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
    let made: MyRecoveryRequest = resp.json().await.unwrap();
    let st = statement(seed, made.id, user.id(), old, log_keys(&keys));
    let resp = holder
        .post(
            &format!("/recovery/requests/{}/approve", made.id),
            &ApproveRequest {
                statement: st.clone(),
            },
        )
        .await;
    assert_eq!(resp.status(), 204, "{:?}", resp.text().await);
    (keys, st)
}

fn recover_body(user: Uuid, keys: &UserKeyPair) -> EntryBody {
    EntryBody::Recover {
        user,
        keys: log_keys(keys),
    }
}

/// `body` on the server's head, signed by the recovery key.
async fn recovery_signed(
    reader: &Account,
    seed: &RecoverySeed,
    vault: Uuid,
    body: EntryBody,
) -> LogEntry {
    let state = reader.state(vault).await;
    sign_entry(
        &seed.key_pair(),
        state.next_entry(RECOVERY_SIGNER, 1_700_000_300, body),
    )
}

/// New sealed keys, distinguishable from [`grant_keys`]' bytes.
fn fresh_grant(user: Uuid, cak: bool, cks: &[Uuid]) -> GrantKeys {
    GrantKeys {
        user_id: user,
        wrapped_vk: Blob(vec![31; 48]),
        wrapped_cak: cak.then(|| Blob(vec![32; 48])),
        wrapped_cks: cks
            .iter()
            .map(|id| SealedCk {
                credential_id: *id,
                sealed: Blob(vec![33; 48]),
            })
            .collect(),
    }
}

async fn holder_recover(
    holder: &Account,
    vault: Uuid,
    entry: &LogEntry,
    grant: GrantKeys,
) -> Response {
    holder
        .post(
            &format!("/recovery/vaults/{vault}/recover"),
            &RecoverRequest {
                entry: Blob(entry.to_bytes().to_vec()),
                grant,
            },
        )
        .await
}

fn rec(id: impl ToString, rtype: &str) -> RecordIn {
    RecordIn {
        id: id.to_string(),
        rtype: rtype.into(),
        schema: 1,
        base_seq: 0,
        envelope: Blob(vec![9; 8]),
        deleted: false,
        key_id: 1,
    }
}

async fn push(account: &Account, vault: Uuid, records: Vec<RecordIn>) {
    let resp = account
        .post(
            &format!("/vaults/{vault}/records"),
            &PushRequest { records },
        )
        .await;
    assert_eq!(resp.status(), 200);
    let results = resp.json::<PushResponse>().await.unwrap().results;
    assert!(
        results.iter().all(|r| matches!(r, PushResult::Ok { .. })),
        "{results:?}"
    );
}

/// Every event that arrives until the stream goes quiet, as JSON text.
async fn drain(socket: &mut Socket) -> HashSet<String> {
    let mut events = HashSet::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(500), next_event(socket)).await
    {
        events.insert(serde_json::to_string(&event).unwrap());
    }
    events
}

fn json(event: StreamEvent) -> String {
    serde_json::to_string(&event).unwrap()
}

// ---------------------------------------------------------------------
// recovery_on, PUT /escrow and recovery_off
// ---------------------------------------------------------------------

#[tokio::test]
async fn recovery_on_needs_escrow_at_the_current_keys_for_a_key_the_server_had() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let _rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    let on = |seed: &RecoverySeed| EntryBody::RecoveryOn {
        keys: recovery_keys(seed),
    };

    let entry = ada.entry(vault, on(&seed)).await;
    expect_error(
        post_escrowed(&ada, vault, &entry, None).await,
        409,
        ErrorCode::EscrowRequired,
    )
    .await;
    for (key_id, cak_key_id) in [(2, 2), (1, 1), (1, 3)] {
        expect_error(
            post_escrowed(
                &ada,
                vault,
                &entry,
                Some(escrow_for(&seed, vault, key_id, cak_key_id)),
            )
            .await,
            400,
            ErrorCode::EscrowInvalid,
        )
        .await;
    }
    let mut empty = escrow_for(&seed, vault, 1, 2);
    empty.sealed_cak = Blob(Vec::new());
    let mut huge = escrow_for(&seed, vault, 1, 2);
    huge.sealed_vk = Blob(vec![1; 4097]);
    for escrow in [empty, huge] {
        expect_error(
            post_escrowed(&ada, vault, &entry, Some(escrow)).await,
            400,
            ErrorCode::EscrowInvalid,
        )
        .await;
    }
    // A key the server never had.
    let stranger = RecoverySeed::generate();
    let unknown = ada.entry(vault, on(&stranger)).await;
    expect_error(
        post_escrowed(
            &ada,
            vault,
            &unknown,
            Some(escrow_for(&stranger, vault, 1, 2)),
        )
        .await,
        400,
        ErrorCode::EscrowInvalid,
    )
    .await;
    // Escrow goes only with recovery_on.
    let add = ada
        .entry(vault, ada.add_body(vault, &bob, Role::Editor, Scope::All))
        .await;
    let resp = ada
        .post(
            &format!("/vaults/{vault}/log"),
            &AppendLogRequest {
                entry: Blob(add.to_bytes().to_vec()),
                grant: Some(grant_keys(bob.id(), true, &[])),
                escrow: Some(escrow_for(&seed, vault, 1, 2)),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::EscrowInvalid).await;
    assert_eq!(vault_recovery(&server, vault).await, "never");
    assert_eq!(escrow_row(&server, vault).await, None);
    assert!(rows(&server, "recovery.enabled").await.is_empty());

    // A member who isn't a Manager can't.
    ada.append_ok(
        vault,
        ada.add_body(vault, &bob, Role::Editor, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;
    let by_bob = ada.entry_by(&bob, vault, on(&seed)).await;
    expect_error(
        post_escrowed(&bob, vault, &by_bob, Some(escrow_for(&seed, vault, 1, 2))).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;

    let done = turn_on(&ada, vault, &seed).await;
    assert!(!done.rotation_due);
    assert_eq!(vault_recovery(&server, vault).await, "on");
    let stored = escrow_row(&server, vault).await.unwrap();
    assert_eq!(
        (stored.key_id, stored.cak_key_id, stored.recovery_key_id),
        (1, 2, current_key_id(&server).await)
    );
    let vk = open_escrow_vault_key(&seed.key_pair(), vault, &stored.sealed_vk).unwrap();
    assert_eq!(vk.as_bytes(), test_vk().as_bytes());
    let cak = open_escrow_cak(&seed.key_pair(), vault, &stored.sealed_cak).unwrap();
    assert_eq!(cak.as_bytes(), test_cak().as_bytes());
    assert_eq!(ada.state(vault).await.recovery, Some(recovery_keys(&seed)));

    let enabled = rows(&server, "recovery.enabled").await;
    assert_eq!(enabled.len(), 1);
    assert_eq!(
        (
            enabled[0].actor_kind.as_str(),
            enabled[0].actor_id,
            enabled[0].vault_id
        ),
        ("user", Some(ada.id()), Some(vault))
    );
    assert_chain(&server).await;
}

#[tokio::test]
async fn vaults_take_an_earlier_key_and_move_to_its_successor_through_put_escrow() {
    let server = TestServer::start().await;
    let first = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &first).await;
    let first_id = current_key_id(&server).await;
    let ada = Account::new(&server, "ada").await;
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    ada.create_vault(&server, a).await;
    ada.create_vault(&server, b).await;

    // The key is replaced.
    let second = RecoverySeed::generate();
    let st = SuccessorStatement {
        old: recovery_keys(&first),
        new: recovery_keys(&second),
        time: 1_700_000_100,
    };
    let signature = first.key_pair().sign(&st.signing_message());
    let public = second.key_pair().public();
    let body = PostSuccessor {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        statement: Blob(st.into_signed(signature).to_bytes()),
        sealed_seeds: vec![SealedSeed {
            user_id: rex.id(),
            sealed: Blob(seal_recovery_seed(&rex.keys.public(), rex.id(), &second).unwrap()),
        }],
    };
    assert_eq!(rex.post("/recovery/successor", &body).await.status(), 200);
    let second_id = current_key_id(&server).await;
    assert_ne!(first_id, second_id);

    // A Manager whose pin is behind turns recovery on with the earlier key.
    turn_on(&ada, a, &first).await;
    assert_eq!(
        escrow_row(&server, a).await.unwrap().recovery_key_id,
        first_id
    );

    let put = |entry: &LogEntry, escrow: Escrow| PutEscrow {
        entry: Blob(entry.to_bytes().to_vec()),
        escrow,
    };
    // Only a recovery_on, and only while recovery is on.
    let off = ada.entry(a, EntryBody::RecoveryOff).await;
    expect_error(
        ada.put(
            &format!("/vaults/{a}/escrow"),
            &put(&off, escrow_for(&second, a, 1, 2)),
        )
        .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let on_b = ada
        .entry(
            b,
            EntryBody::RecoveryOn {
                keys: recovery_keys(&second),
            },
        )
        .await;
    expect_error(
        ada.put(
            &format!("/vaults/{b}/escrow"),
            &put(&on_b, escrow_for(&second, b, 1, 2)),
        )
        .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let move_a = ada
        .entry(
            a,
            EntryBody::RecoveryOn {
                keys: recovery_keys(&second),
            },
        )
        .await;
    expect_error(
        ada.put(
            &format!("/vaults/{a}/escrow"),
            &put(&move_a, escrow_for(&second, a, 2, 2)),
        )
        .await,
        400,
        ErrorCode::EscrowInvalid,
    )
    .await;
    let resp = ada
        .put(
            &format!("/vaults/{a}/escrow"),
            &put(&move_a, escrow_for(&second, a, 1, 2)),
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let stored = escrow_row(&server, a).await.unwrap();
    assert_eq!(stored.recovery_key_id, second_id);
    assert!(open_escrow_vault_key(&second.key_pair(), a, &stored.sealed_vk).is_ok());
    assert_eq!(vault_recovery(&server, a).await, "on");
    assert_eq!(rows(&server, "recovery.enabled").await.len(), 2);
}

#[tokio::test]
async fn recovery_off_drops_the_escrow_and_makes_a_rotation_due() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let _rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;

    // Not on yet: the log refuses it.
    expect_error(
        ada.append(vault, EntryBody::RecoveryOff, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    turn_on(&ada, vault, &seed).await;
    let done = ada.append_ok(vault, EntryBody::RecoveryOff, None).await;
    assert!(done.rotation_due);
    assert_eq!(vault_recovery(&server, vault).await, "off");
    assert_eq!(escrow_row(&server, vault).await, None);
    let disabled = rows(&server, "recovery.disabled").await;
    assert_eq!(disabled.len(), 1);
    assert_eq!(
        (disabled[0].actor_id, disabled[0].vault_id),
        (Some(ada.id()), Some(vault))
    );
    assert!(ada.members(vault).await.rotation_due);
}

// ---------------------------------------------------------------------
// Rotation commits
// ---------------------------------------------------------------------

/// Starts a rotation of `vault` (no records) and returns its id and the
/// signed rotate entry.
async fn rotation(ada: &Account, vault: Uuid) -> (Uuid, Blob) {
    let state = ada.state(vault).await;
    let resp = ada
        .post(
            &format!("/vaults/{vault}/rotations"),
            &StartRotationRequest {
                new_key_id: state.key_id + 1,
                base_seq: state.head_seq,
            },
        )
        .await;
    assert_eq!(resp.status(), 201);
    let id = resp
        .json::<StartRotationResponse>()
        .await
        .unwrap()
        .rotation_id;
    let rotate = ada
        .entry(
            vault,
            EntryBody::Rotate {
                key_id: state.key_id + 1,
                vk_commit: [21; 32],
                cak_key_id: state.cak_key_id + 1,
                cak_commit: [22; 32],
                members: Vec::new(),
            },
        )
        .await;
    (id, Blob(rotate.to_bytes().to_vec()))
}

async fn commit(
    ada: &Account,
    vault: Uuid,
    rotation: Uuid,
    rotate: &Blob,
    escrow: Option<Escrow>,
) -> Response {
    ada.post(
        &format!("/vaults/{vault}/rotations/{rotation}/commit"),
        &CommitRotationRequest {
            entries: vec![rotate.clone()],
            grants: vec![grant_keys(ada.id(), true, &[])],
            escrow,
        },
    )
    .await
}

#[tokio::test]
async fn a_rotation_of_a_recoverable_vault_carries_a_fresh_escrow() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let _rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let (vault, plain) = (Uuid::new_v4(), Uuid::new_v4());
    ada.create_vault(&server, vault).await;
    ada.create_vault(&server, plain).await;
    turn_on(&ada, vault, &seed).await;

    let (id, rotate) = rotation(&ada, vault).await;
    expect_error(
        commit(&ada, vault, id, &rotate, None).await,
        409,
        ErrorCode::EscrowRequired,
    )
    .await;
    expect_error(
        commit(
            &ada,
            vault,
            id,
            &rotate,
            Some(escrow_for(&seed, vault, 1, 2)),
        )
        .await,
        400,
        ErrorCode::EscrowInvalid,
    )
    .await;
    // Nothing changed.
    assert_eq!(ada.members(vault).await.key_id, 1);
    assert_eq!(escrow_row(&server, vault).await.unwrap().key_id, 1);
    let resp = commit(
        &ada,
        vault,
        id,
        &rotate,
        Some(escrow_for(&seed, vault, 2, 3)),
    )
    .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let stored = escrow_row(&server, vault).await.unwrap();
    assert_eq!(
        (stored.key_id, stored.cak_key_id, stored.recovery_key_id),
        (2, 3, current_key_id(&server).await)
    );

    // A vault without recovery takes no escrow.
    let (id, rotate) = rotation(&ada, plain).await;
    expect_error(
        commit(
            &ada,
            plain,
            id,
            &rotate,
            Some(escrow_for(&seed, plain, 2, 3)),
        )
        .await,
        400,
        ErrorCode::EscrowInvalid,
    )
    .await;
    let resp = commit(&ada, plain, id, &rotate, None).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    assert_eq!(escrow_row(&server, plain).await, None);
}

// ---------------------------------------------------------------------
// Manager-signed recover
// ---------------------------------------------------------------------

#[tokio::test]
async fn a_manager_re_adds_a_member_after_an_approved_reset() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let cy = Account::new(&server, "cy").await;
    let dan = Account::new(&server, "dan").await;
    let (vault, recoverable) = (Uuid::new_v4(), Uuid::new_v4());
    for v in [vault, recoverable] {
        ada.create_vault(&server, v).await;
        ada.append_ok(
            v,
            ada.add_body(v, &bob, Role::Editor, Scope::All),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await;
    }
    ada.append_ok(
        vault,
        ada.add_body(vault, &cy, Role::Viewer, Scope::None),
        Some(grant_keys(cy.id(), false, &[])),
    )
    .await;
    turn_on(&ada, recoverable, &seed).await;

    // Without an approved recovery, no recover.
    let early = new_keys();
    let resp = ada
        .append(
            vault,
            recover_body(bob.id(), &early),
            Some(fresh_grant(bob.id(), true, &[])),
        )
        .await;
    let err = expect_error(resp, 403, ErrorCode::Forbidden).await;
    assert_eq!(err.message, "no approved recovery for that member");

    let mut ada_stream = open_stream(&server, &ada.session).await;
    let (keys, st) = recover_keys(&rex, &seed, &bob).await;
    // The approval reaches the Manager of the vault that needs one.
    let heard = drain(&mut ada_stream).await;
    assert!(heard.contains(&json(StreamEvent::PendingRecovers {
        pending_recovers: vault
    })));

    // Managers see who waits, only where holders don't handle it.
    let resp = ada.get(&format!("/vaults/{vault}/pending-recovers")).await;
    assert_eq!(resp.status(), 200);
    let waiting: Vec<ManagerPendingRecover> = resp.json().await.unwrap();
    assert_eq!(waiting.len(), 1);
    let w = &waiting[0];
    assert_eq!((w.user_id, w.username.as_str()), (bob.id(), "bob"));
    assert_eq!(w.new_public_x25519.as_bytes(), keys.public().x25519);
    assert_eq!(w.new_public_ed25519.as_bytes(), keys.public().ed25519);
    assert_eq!(w.key_reset.as_ref(), Some(&st));
    assert_eq!(w.approved_by_name.as_deref(), Some("rex"));
    assert!(w.approved_at > 0);
    let resp = ada
        .get(&format!("/vaults/{recoverable}/pending-recovers"))
        .await;
    assert_eq!(resp.status(), 200);
    assert!(resp
        .json::<Vec<ManagerPendingRecover>>()
        .await
        .unwrap()
        .is_empty());
    expect_error(
        cy.get(&format!("/vaults/{vault}/pending-recovers")).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    expect_error(
        dan.get(&format!("/vaults/{vault}/pending-recovers")).await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    // Keys other than the approved ones are refused.
    let resp = ada
        .append(
            vault,
            recover_body(bob.id(), &early),
            Some(fresh_grant(bob.id(), true, &[])),
        )
        .await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    // The grant is required, and must be bob's with the keys his scope needs.
    expect_error(
        ada.append(vault, recover_body(bob.id(), &keys), None).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    expect_error(
        ada.append(
            vault,
            recover_body(bob.id(), &keys),
            Some(fresh_grant(cy.id(), true, &[])),
        )
        .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    expect_error(
        ada.append(
            vault,
            recover_body(bob.id(), &keys),
            Some(fresh_grant(bob.id(), false, &[])),
        )
        .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    assert!(pending(&server, vault, bob.id()).await);

    let done = ada
        .append_ok(
            vault,
            recover_body(bob.id(), &keys),
            Some(fresh_grant(bob.id(), true, &[])),
        )
        .await;
    assert!(done.rotation_due);
    assert!(!pending(&server, vault, bob.id()).await);
    let grant = grant_of(&server, vault, bob.id()).await;
    assert_eq!(grant.wrapped_vk, vec![31; 48]);
    assert_eq!(grant.wrapped_cak, Some(vec![32; 48]));
    assert_eq!(
        (grant.role, grant.scope.clone()),
        (ApiRole::Editor, halo_server_api::Scope::All)
    );
    assert_eq!(
        ada.state(vault).await.member(bob.id()).unwrap().keys,
        log_keys(&keys)
    );
    let heard = drain(&mut ada_stream).await;
    assert!(heard.contains(&json(StreamEvent::PendingRecovers {
        pending_recovers: vault
    })));
    let resp = ada.get(&format!("/vaults/{vault}/pending-recovers")).await;
    assert!(resp
        .json::<Vec<ManagerPendingRecover>>()
        .await
        .unwrap()
        .is_empty());

    let recovered = rows(&server, "member.recovered").await;
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        (
            recovered[0].actor_kind.as_str(),
            recovered[0].actor_id,
            recovered[0].target_id,
            recovered[0].vault_id
        ),
        ("user", Some(ada.id()), Some(bob.id()), Some(vault))
    );

    // Bob's request shows the vault back.
    let mine: MyRecoveryRequest = bob.get("/me/recovery-request").await.json().await.unwrap();
    let state = mine
        .vaults
        .iter()
        .find(|v| v.vault_id == vault)
        .map(|v| v.state);
    assert_eq!(state, Some(RequestVaultState::Recovered));

    // Done once: another recover finds nothing pending.
    let again = new_keys();
    expect_error(
        ada.append(
            vault,
            recover_body(bob.id(), &again),
            Some(fresh_grant(bob.id(), true, &[])),
        )
        .await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    assert_chain(&server).await;
}

#[tokio::test]
async fn an_admin_reset_after_approval_stops_the_recover() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &bob, Role::Editor, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;
    let (keys, _) = recover_keys(&rex, &seed, &bob).await;
    let waiting: Vec<ManagerPendingRecover> = ada
        .get(&format!("/vaults/{vault}/pending-recovers"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(waiting.len(), 1);
    admin::reset_keys(&server.state, &AuditActor::cli(), bob.id())
        .await
        .unwrap();
    // Nothing to re-add bob with until a new approval.
    let waiting: Vec<ManagerPendingRecover> = ada
        .get(&format!("/vaults/{vault}/pending-recovers"))
        .await
        .json()
        .await
        .unwrap();
    assert!(waiting.is_empty());
    let resp = ada
        .append(
            vault,
            recover_body(bob.id(), &keys),
            Some(fresh_grant(bob.id(), true, &[])),
        )
        .await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    assert!(pending(&server, vault, bob.id()).await);
}

// ---------------------------------------------------------------------
// Holders
// ---------------------------------------------------------------------

#[tokio::test]
async fn holders_recover_members_of_recoverable_vaults() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let cy = Account::new(&server, "cy").await;
    let (on, off) = (Uuid::new_v4(), Uuid::new_v4());
    ada.create_vault(&server, on).await;
    ada.create_vault(&server, off).await;
    turn_on(&ada, on, &seed).await;
    // A Selected scope lists its ids in ascending order.
    let mut ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    ids.sort();
    let [c1, c2, c3] = ids;
    push(
        &ada,
        on,
        vec![
            rec(c1, "credential"),
            rec(c2, "credential"),
            rec(c3, "credential"),
            rec("host-a", "host"),
        ],
    )
    .await;
    ada.append_ok(
        on,
        ada.add_body(on, &bob, Role::Editor, Scope::Selected(vec![c1, c2])),
        Some(grant_keys(bob.id(), false, &[c1, c2])),
    )
    .await;
    ada.append_ok(
        off,
        ada.add_body(off, &bob, Role::Viewer, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;

    let mut rex_stream = open_stream(&server, &rex.session).await;
    let (keys, st) = recover_keys(&rex, &seed, &bob).await;
    drain(&mut rex_stream).await;

    // Someone who doesn't hold the key gets nowhere.
    let material_path = format!("/recovery/vaults/{on}/material?user={}", bob.id());
    expect_error(
        cy.get("/recovery/pending").await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    expect_error(
        cy.get(&material_path).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;
    let entry = recovery_signed(&ada, &seed, on, recover_body(bob.id(), &keys)).await;
    expect_error(
        holder_recover(&cy, on, &entry, fresh_grant(bob.id(), false, &[c1, c2])).await,
        403,
        ErrorCode::NotRecoveryAdmin,
    )
    .await;

    // Holders see only the recoverable vault.
    let resp = rex.get("/recovery/pending").await;
    assert_eq!(resp.status(), 200);
    let listed: Vec<PendingRecover> = resp.json().await.unwrap();
    assert_eq!(
        listed,
        vec![PendingRecover {
            vault_id: on,
            user_id: bob.id(),
            username: "bob".into(),
            role: ApiRole::Editor,
            scope_summary: ScopeSummary::Selected(2),
        }]
    );
    expect_error(
        rex.get(&format!(
            "/recovery/vaults/{off}/material?user={}",
            bob.id()
        ))
        .await,
        404,
        ErrorCode::NoPendingRecover,
    )
    .await;
    expect_error(
        rex.get(&format!("/recovery/vaults/{on}/material?user={}", ada.id()))
            .await,
        404,
        ErrorCode::NoPendingRecover,
    )
    .await;

    // The material: the log, the escrow, the new keys and statement, and
    // exactly the credentials bob's scope names.
    let resp = rex.get(&material_path).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let material: RecoveryMaterial = resp.json().await.unwrap();
    let log = ada.log(on).await;
    assert_eq!(material.log.len(), log.len());
    assert_eq!(material.log[0].as_bytes(), log[0].to_bytes());
    assert_eq!((material.escrow.key_id, material.escrow.cak_key_id), (1, 2));
    assert!(
        open_escrow_vault_key(&seed.key_pair(), on, material.escrow.sealed_vk.as_bytes()).is_ok()
    );
    assert_eq!(material.new_public_x25519.as_bytes(), keys.public().x25519);
    assert_eq!(
        material.new_public_ed25519.as_bytes(),
        keys.public().ed25519
    );
    assert_eq!(material.key_reset, st);
    let mut ids: Vec<String> = material.credentials.iter().map(|r| r.id.clone()).collect();
    ids.sort();
    let mut expected = vec![c1.to_string(), c2.to_string()];
    expected.sort();
    assert_eq!(ids, expected);
    assert!(material.credentials.iter().all(|r| r.rtype == "credential"));

    // A recovery-signed entry never comes through /log.
    expect_error(
        ada.post_log(on, &entry, Some(fresh_grant(bob.id(), false, &[c1, c2])))
            .await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    // Nor a Manager's through the holders' endpoint.
    let managers = ada.entry(on, recover_body(bob.id(), &keys)).await;
    expect_error(
        holder_recover(&rex, on, &managers, fresh_grant(bob.id(), false, &[c1, c2])).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    // Other keys than the approved ones.
    let wrong = recovery_signed(&ada, &seed, on, recover_body(bob.id(), &new_keys())).await;
    expect_error(
        holder_recover(&rex, on, &wrong, fresh_grant(bob.id(), false, &[c1, c2])).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    // The grant must carry the selected credential keys.
    expect_error(
        holder_recover(&rex, on, &entry, fresh_grant(bob.id(), false, &[c1])).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;

    let mut ada_stream = open_stream(&server, &ada.session).await;
    let resp = holder_recover(&rex, on, &entry, fresh_grant(bob.id(), false, &[c1, c2])).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let done: AppendLogResponse = resp.json().await.unwrap();
    assert!(done.rotation_due);
    assert!(!pending(&server, on, bob.id()).await);
    let grant = grant_of(&server, on, bob.id()).await;
    assert_eq!(grant.wrapped_vk, vec![31; 48]);
    let mut cks = vec![(c1, vec![33; 48]), (c2, vec![33; 48])];
    cks.sort();
    assert_eq!(grant.wrapped_cks, cks);
    let recovered = rows(&server, "member.recovered").await;
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        (
            recovered[0].actor_kind.as_str(),
            recovered[0].actor_id,
            recovered[0].target_id
        ),
        ("recovery", Some(rex.id()), Some(bob.id()))
    );
    assert!(drain(&mut ada_stream)
        .await
        .contains(&json(StreamEvent::PendingRecovers {
            pending_recovers: on
        })));
    assert!(drain(&mut rex_stream)
        .await
        .contains(&json(StreamEvent::RecoveryRequests {
            recovery_requests: 0
        })));

    // Done: nothing left for holders, and the material is gone.
    let listed: Vec<PendingRecover> = rex.get("/recovery/pending").await.json().await.unwrap();
    assert!(listed.is_empty());
    expect_error(
        rex.get(&material_path).await,
        404,
        ErrorCode::NoPendingRecover,
    )
    .await;
    assert_eq!(
        ada.state(on).await.member(bob.id()).unwrap().keys,
        log_keys(&keys)
    );
    assert_chain(&server).await;
}

/// After two approvals (A to B, then B to C), a recoverable vault not
/// re-granted in between still logs A, which the latest statement (B to C)
/// doesn't reset: its Managers re-add the member there, not holders.
#[tokio::test]
async fn a_vault_left_behind_by_a_second_recovery_goes_to_its_managers() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let (behind, kept) = (Uuid::new_v4(), Uuid::new_v4());
    for v in [behind, kept] {
        ada.create_vault(&server, v).await;
        turn_on(&ada, v, &seed).await;
        ada.append_ok(
            v,
            ada.add_body(v, &bob, Role::Editor, Scope::All),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await;
    }

    // First recovery (A to B): holders re-grant only `kept`.
    let (first, _) = recover_keys(&rex, &seed, &bob).await;
    let entry = recovery_signed(&ada, &seed, kept, recover_body(bob.id(), &first)).await;
    let resp = holder_recover(&rex, kept, &entry, fresh_grant(bob.id(), true, &[])).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    assert_eq!(
        ada.state(behind).await.member(bob.id()).unwrap().keys,
        log_keys(&bob.keys)
    );

    // Second recovery (B to C).
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let (second, _) = recover_keys_from(&rex, &seed, &bob, log_keys(&first)).await;
    let heard = drain(&mut ada_stream).await;
    assert!(heard.contains(&json(StreamEvent::PendingRecovers {
        pending_recovers: behind
    })));
    assert!(!heard.contains(&json(StreamEvent::PendingRecovers {
        pending_recovers: kept
    })));

    // Holders see only `kept`, whose log holds B.
    let listed: Vec<PendingRecover> = rex.get("/recovery/pending").await.json().await.unwrap();
    let vaults: Vec<Uuid> = listed.iter().map(|p| p.vault_id).collect();
    assert_eq!(vaults, vec![kept]);
    expect_error(
        rex.get(&format!(
            "/recovery/vaults/{behind}/material?user={}",
            bob.id()
        ))
        .await,
        404,
        ErrorCode::NoPendingRecover,
    )
    .await;
    let entry = recovery_signed(&ada, &seed, behind, recover_body(bob.id(), &second)).await;
    expect_error(
        holder_recover(&rex, behind, &entry, fresh_grant(bob.id(), true, &[])).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    let mine: MyRecoveryRequest = bob.get("/me/recovery-request").await.json().await.unwrap();
    let state_of = |v: Uuid| {
        mine.vaults
            .iter()
            .find(|x| x.vault_id == v)
            .map(|x| x.state)
    };
    assert_eq!(state_of(behind), Some(RequestVaultState::WaitingForManager));
    assert_eq!(state_of(kept), Some(RequestVaultState::WaitingForHolder));

    // Managers see `behind` (with the current keys), not `kept`.
    let waiting: Vec<ManagerPendingRecover> = ada
        .get(&format!("/vaults/{behind}/pending-recovers"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].user_id, bob.id());
    assert_eq!(
        waiting[0].new_public_x25519.as_bytes(),
        second.public().x25519
    );
    assert_eq!(
        waiting[0].new_public_ed25519.as_bytes(),
        second.public().ed25519
    );
    // The latest statement (B to C) doesn't reset this log's keys (A): it
    // is left out, and the Manager compares fingerprints instead.
    assert_eq!(waiting[0].key_reset, None);
    let waiting: Vec<ManagerPendingRecover> = ada
        .get(&format!("/vaults/{kept}/pending-recovers"))
        .await
        .json()
        .await
        .unwrap();
    assert!(waiting.is_empty(), "holders handle it");

    // A Manager's re-add with the current keys works.
    ada.append_ok(
        behind,
        recover_body(bob.id(), &second),
        Some(fresh_grant(bob.id(), true, &[])),
    )
    .await;
    assert!(!pending(&server, behind, bob.id()).await);
    assert_eq!(
        ada.state(behind).await.member(bob.id()).unwrap().keys,
        log_keys(&second)
    );
    assert_chain(&server).await;
}

#[tokio::test]
async fn material_needs_a_signed_reset_and_a_recoverable_vault() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    turn_on(&ada, vault, &seed).await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &bob, Role::Editor, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;
    let (keys, _) = recover_keys(&rex, &seed, &bob).await;
    let path = format!("/recovery/vaults/{vault}/material?user={}", bob.id());
    let pending_path = format!("/vaults/{vault}/pending-recovers");
    assert_eq!(rex.get(&path).await.status(), 200);
    let listed: Vec<PendingRecover> = rex.get("/recovery/pending").await.json().await.unwrap();
    assert_eq!(listed.len(), 1);
    let waiting: Vec<ManagerPendingRecover> = ada.get(&pending_path).await.json().await.unwrap();
    assert!(waiting.is_empty(), "holders handle it");
    expect_error(
        rex.get(&format!("/recovery/vaults/{vault}/material")).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;

    // An approval without a statement (a web admin's) leaves no material.
    let user = bob.id();
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute(
                "UPDATE user_keys SET key_reset_statement = NULL WHERE user_id = ?1",
                [user],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    expect_error(rex.get(&path).await, 404, ErrorCode::NoPendingRecover).await;
    // It goes to the Managers even though the vault is recoverable.
    let listed: Vec<PendingRecover> = rex.get("/recovery/pending").await.json().await.unwrap();
    assert!(listed.is_empty());
    let waiting: Vec<ManagerPendingRecover> = ada.get(&pending_path).await.json().await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].user_id, bob.id());
    // Holders can't complete it.
    let entry = recovery_signed(&ada, &seed, vault, recover_body(bob.id(), &keys)).await;
    let err = expect_error(
        holder_recover(&rex, vault, &entry, fresh_grant(bob.id(), true, &[])).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    assert_eq!(err.message, "no approved recovery for that member");
    assert!(pending(&server, vault, bob.id()).await);

    // Recovery off: the Managers handle it.
    ada.append_ok(vault, EntryBody::RecoveryOff, None).await;
    expect_error(rex.get(&path).await, 404, ErrorCode::NoPendingRecover).await;
    let listed: Vec<PendingRecover> = rex.get("/recovery/pending").await.json().await.unwrap();
    assert!(listed.is_empty());
    let resp = ada.get(&pending_path).await;
    let waiting: Vec<ManagerPendingRecover> = resp.json().await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].key_reset, None);
}

#[tokio::test]
async fn holders_cant_recover_in_a_vault_with_recovery_off() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    turn_on(&ada, vault, &seed).await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &bob, Role::Editor, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;
    ada.append_ok(vault, EntryBody::RecoveryOff, None).await;
    let (keys, _) = recover_keys(&rex, &seed, &bob).await;
    // Signed on the state before recovery_off would have been the only way;
    // on the current head the log refuses the recovery signer.
    let entry = recovery_signed(&ada, &seed, vault, recover_body(bob.id(), &keys)).await;
    expect_error(
        holder_recover(&rex, vault, &entry, fresh_grant(bob.id(), true, &[])).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    assert!(pending(&server, vault, bob.id()).await);
    assert!(rows(&server, "member.recovered").await.is_empty());
}

#[tokio::test]
async fn a_selected_member_is_recovered_without_keys_for_deleted_credentials() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    turn_on(&ada, vault, &seed).await;
    let mut ids = [Uuid::new_v4(), Uuid::new_v4()];
    ids.sort();
    let [kept, gone] = ids;
    push(
        &ada,
        vault,
        vec![rec(kept, "credential"), rec(gone, "credential")],
    )
    .await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &bob, Role::Viewer, Scope::Selected(vec![kept, gone])),
        Some(grant_keys(bob.id(), false, &[kept, gone])),
    )
    .await;
    // The credential is deleted; bob's scope still names it.
    let seq = ada
        .get(&format!("/vaults/{vault}/changes?cursor=0"))
        .await
        .json::<halo_server_api::ChangesResponse>()
        .await
        .unwrap()
        .records
        .iter()
        .find(|r| r.id == gone.to_string())
        .unwrap()
        .seq;
    let mut tombstone = rec(gone, "credential");
    tombstone.deleted = true;
    tombstone.base_seq = seq;
    push(&ada, vault, vec![tombstone]).await;

    let (keys, _) = recover_keys(&rex, &seed, &bob).await;
    let material: RecoveryMaterial = rex
        .get(&format!(
            "/recovery/vaults/{vault}/material?user={}",
            bob.id()
        ))
        .await
        .json()
        .await
        .unwrap();
    let served: Vec<String> = material.credentials.iter().map(|r| r.id.clone()).collect();
    assert_eq!(served, vec![kept.to_string()]);

    let entry = recovery_signed(&ada, &seed, vault, recover_body(bob.id(), &keys)).await;
    // A key for a credential outside the scope is still refused.
    let mut stray = fresh_grant(bob.id(), false, &[kept]);
    stray.wrapped_cks.push(SealedCk {
        credential_id: Uuid::new_v4(),
        sealed: Blob(vec![33; 48]),
    });
    expect_error(
        holder_recover(&rex, vault, &entry, stray).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    // The live credential still needs its key.
    expect_error(
        holder_recover(&rex, vault, &entry, fresh_grant(bob.id(), false, &[])).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let resp = holder_recover(&rex, vault, &entry, fresh_grant(bob.id(), false, &[kept])).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let grant = grant_of(&server, vault, bob.id()).await;
    assert_eq!(grant.wrapped_cks, vec![(kept, vec![33; 48])]);
    assert_eq!(
        grant.scope,
        halo_server_api::Scope::Selected(vec![kept, gone]),
        "the scope is unchanged"
    );
    assert!(!pending(&server, vault, bob.id()).await);
}

// ---------------------------------------------------------------------
// Pending recovers end with membership
// ---------------------------------------------------------------------

#[tokio::test]
async fn leaving_removal_and_deletion_clear_pending_recovers() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let cy = Account::new(&server, "cy").await;
    let (vault, other) = (Uuid::new_v4(), Uuid::new_v4());
    for v in [vault, other] {
        ada.create_vault(&server, v).await;
        for who in [&bob, &cy] {
            ada.append_ok(
                v,
                ada.add_body(v, who, Role::Viewer, Scope::None),
                Some(grant_keys(who.id(), false, &[])),
            )
            .await;
        }
    }
    recover_keys(&rex, &seed, &bob).await;
    recover_keys(&rex, &seed, &cy).await;
    for v in [vault, other] {
        assert!(pending(&server, v, bob.id()).await);
        assert!(pending(&server, v, cy.id()).await);
    }

    // Bob leaves (signing with the keys the log still pins).
    assert_eq!(bob.leave(vault).await.status(), 204);
    assert!(!pending(&server, vault, bob.id()).await);
    assert!(pending(&server, other, bob.id()).await);
    // A Manager removes cy.
    ada.append_ok(vault, EntryBody::Remove { user: cy.id() }, None)
        .await;
    assert!(!pending(&server, vault, cy.id()).await);
    // Deleting the other vault drops its pending recovers.
    assert_eq!(ada.delete(&format!("/vaults/{other}")).await.status(), 204);
    assert!(!pending(&server, other, bob.id()).await);
    assert!(!pending(&server, other, cy.id()).await);
}

// ---------------------------------------------------------------------
// Web admin
// ---------------------------------------------------------------------

#[tokio::test]
async fn the_admin_sees_recoverable_vaults_and_vaults_no_manager_can_manage() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let rex = first_holder(&server, "rex", &seed).await;
    let ada = Account::new(&server, "ada").await;
    let eve = Account::new(&server, "eve").await;
    let bob = Account::new(&server, "bob").await;
    // ada manages one vault with recovery never set and one with it on; eve
    // manages one with it off.
    let (never, on, off) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    ada.create_vault(&server, never).await;
    ada.create_vault(&server, on).await;
    eve.create_vault(&server, off).await;
    turn_on(&ada, on, &seed).await;
    turn_on(&eve, off, &seed).await;
    eve.append_ok(off, EntryBody::RecoveryOff, None).await;
    for (manager, v) in [(&ada, never), (&ada, on), (&eve, off)] {
        manager
            .append_ok(
                v,
                manager.add_body(v, &bob, Role::Editor, Scope::All),
                Some(grant_keys(bob.id(), true, &[])),
            )
            .await;
    }

    let listed = admin::list_vaults(&server.state).await.unwrap();
    let recovery = |v: Uuid| listed.iter().find(|s| s.id == v).unwrap().recovery;
    assert_eq!(recovery(never), store::VaultRecovery::Never);
    assert_eq!(recovery(on), store::VaultRecovery::On);
    assert_eq!(recovery(off), store::VaultRecovery::Off);
    let no_manager = |v: Uuid| {
        let state = server.state.clone();
        async move { admin::vault_detail(&state, v).await.unwrap().no_manager }
    };
    for v in [never, on, off] {
        assert!(!no_manager(v).await);
    }

    // Ada's keys are reset by an approved recovery: her vaults wait for her.
    recover_keys(&rex, &seed, &ada).await;
    assert!(no_manager(never).await);
    assert!(!no_manager(on).await, "holders can recover it");
    // Eve's keys are reset by an admin.
    admin::reset_keys(&server.state, &AuditActor::cli(), eve.id())
        .await
        .unwrap();
    assert!(no_manager(off).await);
}

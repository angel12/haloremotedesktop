//! The membership log, members, users, leave endpoints, and
//! `POST /vaults` with its genesis, against an in-process server.

mod common;

use common::shared::{add, assert_quiet, grant_keys, next_event, open_stream, Account};
use common::{create_vault_response, expect_error, genesis_for, keys_for, log_keys, sign_entry};
use halo_core_vault::UserKeyPair;
use halo_server::store;
use halo_server::testing::TestServer;
use halo_server::StoreError;
use halo_server_api::{Blob, CreateVaultRequest, ErrorCode, StreamEvent};
use halo_vault_log::{genesis_entry, EntryBody, LogEntry, Role, Scope};
use uuid::Uuid;

const C1: Uuid = Uuid::from_u128(0xc1);
const C2: Uuid = Uuid::from_u128(0xc2);
const C3: Uuid = Uuid::from_u128(0xc3);

/// Ada and bob, and ada's server vault (genesis with `cak_key_id` 2).
async fn setup() -> (TestServer, Account, Account, Uuid) {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    (server, ada, bob, vault)
}

/// A legacy (slice 2) vault of ada's with a genesis not yet posted.
async fn legacy() -> (TestServer, Account, Account, Uuid) {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bob = Account::new(&server, "bob").await;
    let vault = Uuid::new_v4();
    ada.create_legacy_vault(&server, vault).await;
    (server, ada, bob, vault)
}

async fn grant_of(account: &Account, vault: Uuid) -> halo_server_api::Grant {
    let list = account.vaults().await;
    list.vaults
        .into_iter()
        .find(|v| v.id == vault)
        .expect("the vault is listed")
        .grant
}

async fn rotation_due(account: &Account, vault: Uuid) -> bool {
    account.members(vault).await.rotation_due
}

// ---- GET /users

#[tokio::test]
async fn user_search_lists_users_with_keys_by_prefix() {
    let (server, ada, bob, _) = setup().await;
    Account::new(&server, "Bobby").await;
    let off = Account::new(&server, "bozo").await;
    server.add_user("bo-keyless", "password-1").await;
    let off_id = off.id();
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<bool, StoreError> {
            store::set_disabled(conn, off_id, true)
        })
        .unwrap();

    let found = ada.search("bo").await;
    let names: Vec<&str> = found.iter().map(|u| u.username.as_str()).collect();
    assert_eq!(names, ["bob", "Bobby"]);
    assert_eq!(found[0].id, bob.id());
    let public = keys_for(bob.id()).public();
    assert_eq!(found[0].public_x25519, Blob(public.x25519.to_vec()));
    assert_eq!(found[0].public_ed25519, Blob(public.ed25519.to_vec()));
    assert_eq!(ada.search("BOB").await.len(), 2);
    assert!(ada.search("zz").await.is_empty());
    // An empty prefix lists everyone with keys, who isn't disabled.
    assert_eq!(ada.search("").await.len(), 3);

    let resp = reqwest::get(server.api("/users?q=b")).await.unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
    expect_error(ada.get("/users").await, 400, ErrorCode::BadRequest).await;
}

// ---- POST /vaults with a genesis

fn genesis_with(
    signing: &UserKeyPair,
    creator: Uuid,
    vault: Uuid,
    key_id: u32,
    cak_key_id: u32,
) -> LogEntry {
    sign_entry(
        signing,
        genesis_entry(
            vault,
            1_700_000_000,
            creator,
            log_keys(signing),
            key_id,
            [1; 32],
            cak_key_id,
            [2; 32],
        ),
    )
}

async fn create_with(
    account: &Account,
    id: Uuid,
    genesis: Vec<u8>,
    cak: Vec<u8>,
) -> reqwest::Response {
    account
        .post(
            "/vaults",
            &CreateVaultRequest {
                id,
                genesis: Blob(genesis),
                wrapped_vk: Blob(vec![1; 32]),
                wrapped_cak: Blob(cak),
            },
        )
        .await
}

#[tokio::test]
async fn creating_a_vault_stores_its_genesis_and_keys() {
    let (server, ada, _, _) = setup().await;
    let id = Uuid::new_v4();
    let created = ada.create_vault(&server, id).await;
    assert_eq!(created.grant.key_id, 1);
    assert_eq!(created.grant.cak_key_id, 2);
    assert_eq!(created.grant.wrapped_cak, Some(Blob(vec![2; 32])));
    let log = ada.log(id).await;
    assert_eq!(log, [genesis_for(ada.id(), id, 2)]);
    let head = created.log_head.unwrap();
    assert_eq!((head.seq, head.hash.as_bytes()), (0, &log[0].hash()[..]));
    assert!(!created.rotation_due);
}

#[tokio::test]
async fn a_genesis_that_breaks_a_rule_creates_nothing() {
    let (server, ada, bob, _) = setup().await;
    let (a, b) = (ada.id(), bob.id());
    let id = Uuid::new_v4();
    let mine = |key_id, cak| {
        genesis_with(&ada.keys, a, id, key_id, cak)
            .to_bytes()
            .to_vec()
    };
    let cak = vec![2; 32];

    // Someone else's genesis, another vault's, wrong key generations.
    let theirs = genesis_with(&bob.keys, b, id, 1, 2).to_bytes().to_vec();
    for genesis in [
        theirs,
        genesis_with(&ada.keys, a, Uuid::new_v4(), 1, 2)
            .to_bytes()
            .to_vec(),
        mine(2, 2),
        mine(1, 1),
        mine(1, 3),
        Vec::new(),
        b"not an entry".to_vec(),
    ] {
        let resp = create_with(&ada, id, genesis, cak.clone()).await;
        expect_error(resp, 400, ErrorCode::LogInvalid).await;
    }
    // A signature that doesn't verify.
    let mut forged = mine(1, 2);
    *forged.last_mut().unwrap() ^= 1;
    expect_error(
        create_with(&ada, id, forged, cak.clone()).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    // The CAK is required.
    expect_error(
        create_with(&ada, id, mine(1, 2), Vec::new()).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    // Keys that aren't the server's for the caller.
    let stranger = UserKeyPair::generate();
    let resp = create_with(
        &ada,
        id,
        genesis_with(&stranger, a, id, 1, 2).to_bytes().to_vec(),
        cak.clone(),
    )
    .await;
    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
    // No key pair on the server at all.
    let user = server.add_user("cy", "password-1").await;
    let cy = common::sign_in(&server, &user).await;
    let resp = create_vault_response_without_keys(&server, &cy, id).await;
    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
    assert!(ada.vaults().await.vaults.iter().all(|v| v.id != id));
}

/// `POST /vaults` for a user who never uploaded a key pair.
async fn create_vault_response_without_keys(
    server: &TestServer,
    session: &halo_server_api::SignInResponse,
    id: Uuid,
) -> reqwest::Response {
    common::client()
        .post(server.api("/vaults"))
        .bearer_auth(&session.access)
        .json(&CreateVaultRequest {
            id,
            genesis: Blob(genesis_for(session.user_id, id, 2).to_bytes().to_vec()),
            wrapped_vk: Blob(vec![1; 32]),
            wrapped_cak: Blob(vec![2; 32]),
        })
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn creating_the_same_vault_again_still_reports_it_exists() {
    let (server, ada, _, vault) = setup().await;
    let resp = create_vault_response(&server, &ada.session, vault).await;
    expect_error(resp, 409, ErrorCode::VaultExists).await;
}

#[tokio::test]
async fn creation_retry_after_the_owner_loses_access_returns_no_vault() {
    let (server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Manager, Scope::All).await;
    halo_server::admin::remove_member(
        &server.state,
        &halo_server::audit::AuditActor::cli(),
        vault,
        ada.id(),
    )
    .await
    .unwrap();

    let resp = create_vault_response(&server, &ada.session, vault).await;
    let err = expect_error(resp, 409, ErrorCode::VaultIdUnavailable).await;
    assert!(err.vault.is_none());
}

// ---- GET /vaults/{v}/log and /members

#[tokio::test]
async fn the_log_is_served_to_members_after_a_seq() {
    let (server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    assert_eq!(ada.log(vault).await.len(), 2);
    let resp = bob.get(&format!("/vaults/{vault}/log?after=0")).await;
    let after: halo_server_api::LogResponse = resp.json().await.unwrap();
    assert_eq!(after.entries.len(), 1);
    assert_eq!(
        after.entries[0].as_bytes(),
        ada.log(vault).await[1].to_bytes()
    );
    let resp = bob.get(&format!("/vaults/{vault}/log?after=1")).await;
    let none: halo_server_api::LogResponse = resp.json().await.unwrap();
    assert!(none.entries.is_empty());

    let cy = Account::new(&server, "cy").await;
    for path in ["log", "members"] {
        let resp = cy.get(&format!("/vaults/{vault}/{path}")).await;
        expect_error(resp, 404, ErrorCode::NotFound).await;
    }
}

#[tokio::test]
async fn members_lists_everyone_to_any_member() {
    let (server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
    let seen = bob.members(vault).await;
    assert_eq!((seen.key_id, seen.rotation_due), (1, false));
    let rows: Vec<_> = seen
        .members
        .iter()
        .map(|m| (m.username.as_str(), m.role, m.admin_removed))
        .collect();
    assert_eq!(
        rows,
        [
            ("ada", halo_server_api::Role::Manager, false),
            ("bob", halo_server_api::Role::Viewer, false)
        ]
    );
    assert_eq!(seen.members[1].scope, halo_server_api::Scope::All);
    assert_eq!(seen.members, ada.members(vault).await.members);

    // An administrator-removed member still shows, flagged.
    let (v, b) = (vault, bob.id());
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<bool, StoreError> {
            store::mark_admin_removed(conn, v, b, 5)
        })
        .unwrap();
    let seen = ada.members(vault).await;
    assert!(seen
        .members
        .iter()
        .any(|m| m.user_id == b && m.admin_removed));
}

// ---- POST /vaults/{v}/log: rules every entry obeys

#[tokio::test]
async fn adding_a_member_grants_them_the_vault() {
    let (_server, ada, bob, vault) = setup().await;
    let done = ada
        .append_ok(
            vault,
            ada.add_body(vault, &bob, Role::Editor, Scope::All),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await;
    let log = ada.log(vault).await;
    assert_eq!(done.head.seq, 1);
    assert_eq!(done.head.hash.as_bytes(), &log[1].hash()[..]);
    assert!(!done.rotation_due);

    let grant = grant_of(&bob, vault).await;
    assert_eq!(grant.role, halo_server_api::Role::Editor);
    assert_eq!(grant.scope, halo_server_api::Scope::All);
    assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
    assert_eq!(grant.wrapped_vk, Blob(vec![11; 48]));
    assert_eq!(grant.wrapped_cak, Some(Blob(vec![12; 48])));
    let listed = bob.vaults().await.vaults.remove(0);
    assert_eq!(listed.log_head.unwrap().seq, 1);
    assert_eq!(ada.members(vault).await.members.len(), 2);
}

#[tokio::test]
async fn an_add_needs_exactly_the_keys_its_scope_needs() {
    let (_server, ada, bob, vault) = setup().await;
    let body = |scope: Scope| ada.add_body(vault, &bob, Role::Editor, scope);
    let bad = |resp| expect_error(resp, 400, ErrorCode::BadRequest);

    // No grant, the wrong member's, an empty vault key.
    bad(ada.append(vault, body(Scope::All), None).await).await;
    let other = grant_keys(ada.id(), true, &[]);
    bad(ada.append(vault, body(Scope::All), Some(other)).await).await;
    let mut empty = grant_keys(bob.id(), true, &[]);
    empty.wrapped_vk = Blob::default();
    bad(ada.append(vault, body(Scope::All), Some(empty)).await).await;
    // All needs the CAK (the vault's is no longer derived); None and
    // Selected take none.
    bad(ada
        .append(
            vault,
            body(Scope::All),
            Some(grant_keys(bob.id(), false, &[])),
        )
        .await)
    .await;
    bad(ada
        .append(
            vault,
            body(Scope::None),
            Some(grant_keys(bob.id(), true, &[])),
        )
        .await)
    .await;
    let selected = Scope::Selected(vec![C1, C2]);
    bad(ada
        .append(
            vault,
            body(selected.clone()),
            Some(grant_keys(bob.id(), true, &[C1, C2])),
        )
        .await)
    .await;
    // Selected needs a key per id: missing, extra, or twice.
    for cks in [vec![C1], vec![C1, C2, C3], vec![C1, C1, C2], vec![C1, C3]] {
        bad(ada
            .append(
                vault,
                body(selected.clone()),
                Some(grant_keys(bob.id(), false, &cks)),
            )
            .await)
        .await;
    }
    // None of those changed the log.
    assert_eq!(ada.log(vault).await.len(), 1);

    ada.append_ok(
        vault,
        body(selected),
        Some(grant_keys(bob.id(), false, &[C2, C1])),
    )
    .await;
    let grant = grant_of(&bob, vault).await;
    assert_eq!(grant.wrapped_cak, None);
    let ids: Vec<Uuid> = grant.wrapped_cks.iter().map(|c| c.credential_id).collect();
    assert_eq!(ids, [C1, C2]);
}

#[tokio::test]
async fn an_entry_must_follow_the_head_or_conflict() {
    let (server, ada, bob, vault) = setup().await;
    let cy = Account::new(&server, "cy").await;
    let first = ada
        .entry(vault, ada.add_body(vault, &bob, Role::Viewer, Scope::All))
        .await;
    let stale = ada
        .entry(vault, ada.add_body(vault, &cy, Role::Viewer, Scope::All))
        .await;
    let resp = ada
        .post_log(vault, &first, Some(grant_keys(bob.id(), true, &[])))
        .await;
    assert_eq!(resp.status(), 200);
    let resp = ada
        .post_log(vault, &stale, Some(grant_keys(cy.id(), true, &[])))
        .await;
    let err = expect_error(resp, 409, ErrorCode::LogConflict).await;
    let head = err.log_head.expect("the body carries the head");
    assert_eq!((head.seq, head.hash.as_bytes()), (1, &first.hash()[..]));
    assert_eq!(ada.log(vault).await.len(), 2);
    // Rebuilt on the new head, it goes through.
    add(&ada, vault, &cy, Role::Viewer, Scope::All).await;
    assert_eq!(ada.log(vault).await.len(), 3);
}

#[tokio::test]
async fn entries_that_do_not_replay_are_invalid() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    let grant = || Some(grant_keys(bob.id(), true, &[]));

    // Already a member.
    let resp = ada
        .append(
            vault,
            ada.add_body(vault, &bob, Role::Editor, Scope::All),
            grant(),
        )
        .await;
    let err = expect_error(resp, 400, ErrorCode::LogInvalid).await;
    assert!(err.message.contains("already a member"), "{}", err.message);
    // A manager with a limited scope.
    let resp = ada
        .append(
            vault,
            Account::change_body(vault, bob.id(), Role::Manager, Scope::Selected(vec![C1])),
            grant(),
        )
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    // Someone who isn't a member.
    let stranger = Uuid::new_v4();
    let resp = ada
        .append(vault, EntryBody::Remove { user: stranger }, None)
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    // A wrong sequence number on the right previous hash, and a bad signature.
    let state = ada.state(vault).await;
    let mut unsigned = state.next_entry(ada.id(), 0, EntryBody::Remove { user: bob.id() });
    unsigned.seq += 5;
    let skipped = sign_entry(&ada.keys, unsigned);
    expect_error(
        ada.post_log(vault, &skipped, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    let unsigned = state.next_entry(ada.id(), 0, EntryBody::Remove { user: bob.id() });
    let forged = sign_entry(&bob.keys, unsigned);
    expect_error(
        ada.post_log(vault, &forged, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    // Garbage, and a rotation (those go through /rotations).
    let resp = ada
        .post(
            &format!("/vaults/{vault}/log"),
            &halo_server_api::AppendLogRequest {
                escrow: None,
                entry: Blob(vec![1, 2, 3]),
                grant: None,
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    let rotate = EntryBody::Rotate {
        key_id: 2,
        vk_commit: [3; 32],
        cak_key_id: 3,
        cak_commit: [4; 32],
        members: Vec::new(),
    };
    let resp = ada.append(vault, rotate, None).await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    assert_eq!(ada.log(vault).await.len(), 2);
}

#[tokio::test]
async fn only_the_signer_who_is_a_manager_may_append() {
    let (server, ada, bob, vault) = setup().await;
    let cy = Account::new(&server, "cy").await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;

    // Bob's entry, posted by ada: the signer must be the caller.
    let by_bob = ada
        .entry_by(
            &bob,
            vault,
            bob.add_body(vault, &cy, Role::Viewer, Scope::All),
        )
        .await;
    let resp = ada
        .post_log(vault, &by_bob, Some(grant_keys(cy.id(), true, &[])))
        .await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    // Bob signing his own: not a manager.
    let resp = bob
        .post_log(vault, &by_bob, Some(grant_keys(cy.id(), true, &[])))
        .await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    // Cy isn't a member at all.
    let by_cy = ada
        .entry_by(&cy, vault, EntryBody::Remove { user: bob.id() })
        .await;
    assert_eq!(cy.post_log(vault, &by_cy, None).await.status(), 404);
    assert_eq!(ada.log(vault).await.len(), 2);
}

/// A Manager whom the directory rules narrowed (their grant says Editor,
/// the signed log still says Manager) can't sign member changes, so they
/// can't regrant themselves; they may still leave.
#[tokio::test]
async fn a_manager_narrowed_by_the_rules_cannot_change_the_members() {
    let (server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Manager, Scope::All).await;
    let bob_id = bob.id();
    server
        .state
        .db()
        .run_blocking(move |conn| {
            store::set_grant_role(conn, vault, bob_id, halo_server_api::Role::Editor)
        })
        .unwrap();

    let regrant = Account::change_body(vault, bob.id(), Role::Manager, Scope::All);
    let entry = bob.entry_by(&bob, vault, regrant).await;
    let resp = bob.post_log(vault, &entry, None).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    assert_eq!(
        grant_of(&bob, vault).await.role,
        halo_server_api::Role::Editor
    );

    bob.append_ok(vault, EntryBody::Remove { user: bob.id() }, None)
        .await;
}

#[tokio::test]
async fn an_added_member_whose_keys_differ_from_the_servers_is_refused() {
    let (_server, ada, bob, vault) = setup().await;
    let swapped = EntryBody::Add {
        user: bob.id(),
        keys: log_keys(&UserKeyPair::generate()),
        role: Role::Viewer,
        scope: Scope::All,
        ck_commits: Vec::new(),
        via_rules: Vec::new(),
    };
    let resp = ada
        .append(vault, swapped, Some(grant_keys(bob.id(), true, &[])))
        .await;
    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
    // A user the server has no keys for.
    let nobody = EntryBody::Add {
        user: Uuid::new_v4(),
        keys: log_keys(&bob.keys),
        role: Role::Viewer,
        scope: Scope::All,
        ck_commits: Vec::new(),
        via_rules: Vec::new(),
    };
    let ghost = grant_keys(Uuid::nil(), true, &[]);
    let resp = ada.append(vault, nobody, Some(ghost)).await;
    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
    assert_eq!(ada.log(vault).await.len(), 1);
}

// ---- Genesis through /log (legacy vaults)

#[tokio::test]
async fn a_legacy_vault_needs_a_genesis_before_any_other_entry() {
    let (_server, ada, bob, vault) = legacy().await;
    assert_eq!(ada.vaults().await.vaults[0].log_head, None);
    assert!(ada.log(vault).await.is_empty());
    let add = ada.add_body(vault, &bob, Role::Viewer, Scope::All);
    // There's no state to build entries on, so sign them by hand.
    let unsigned = |body| halo_vault_log::UnsignedEntry {
        vault_id: vault,
        seq: 1,
        prev_hash: [0; 32],
        time: 0,
        signer: ada.id(),
        body,
    };
    for body in [add, EntryBody::Remove { user: bob.id() }] {
        let entry = sign_entry(&ada.keys, unsigned(body));
        let resp = ada
            .post_log(vault, &entry, Some(grant_keys(bob.id(), false, &[])))
            .await;
        expect_error(resp, 409, ErrorCode::LogMissing).await;
    }
}

#[tokio::test]
async fn the_owner_starts_a_legacy_log_with_a_derived_cak_genesis() {
    let (server, ada, bob, vault) = legacy().await;
    // A member who isn't the owner can't.
    let (v, b) = (vault, bob.id());
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<(), StoreError> {
            store::insert_grant(
                conn,
                v,
                &store::NewGrant {
                    user_id: b,
                    role: halo_server_api::Role::Manager,
                    scope: halo_server_api::Scope::All,
                    key_id: 1,
                    cak_key_id: 1,
                    wrapped_vk: vec![9; 32],
                    keys: store::GrantKeys::default(),
                },
                1,
            )
        })
        .unwrap();
    let theirs = genesis_for(bob.id(), vault, 1);
    expect_error(
        bob.post_log(vault, &theirs, None).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    // The owner's must commit to the derived CAK (generation 1) and key 1.
    let wrong_cak = genesis_for(ada.id(), vault, 2);
    expect_error(
        ada.post_log(vault, &wrong_cak, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    let wrong_key = genesis_with(&ada.keys, ada.id(), vault, 2, 1);
    expect_error(
        ada.post_log(vault, &wrong_key, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    let elsewhere = genesis_for(ada.id(), Uuid::new_v4(), 1);
    expect_error(
        ada.post_log(vault, &elsewhere, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
    let stranger = genesis_with(&UserKeyPair::generate(), ada.id(), vault, 1, 1);
    expect_error(
        ada.post_log(vault, &stranger, None).await,
        409,
        ErrorCode::KeyMismatch,
    )
    .await;
    assert!(ada.log(vault).await.is_empty());

    let genesis = genesis_for(ada.id(), vault, 1);
    let resp = ada
        .post(
            &format!("/vaults/{vault}/log"),
            &halo_server_api::AppendLogRequest {
                entry: Blob(genesis.to_bytes().to_vec()),
                grant: None,
                escrow: Some(halo_server_api::Escrow {
                    key_id: 1,
                    cak_key_id: 1,
                    sealed_vk: Blob(vec![1; 80]),
                    sealed_cak: Blob(vec![2; 80]),
                }),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::EscrowInvalid).await;
    assert!(ada.log(vault).await.is_empty());

    let done = ada
        .post_log(vault, &genesis, None)
        .await
        .json::<halo_server_api::AppendLogResponse>()
        .await
        .unwrap();
    assert_eq!(done.head.seq, 0);
    assert_eq!(ada.log(vault).await, std::slice::from_ref(&genesis));
    let grant = grant_of(&ada, vault).await;
    assert_eq!((grant.key_id, grant.cak_key_id), (1, 1));
    // Only into an empty log.
    let resp = ada.post_log(vault, &genesis, None).await;
    let err = expect_error(resp, 409, ErrorCode::LogConflict).await;
    assert_eq!(err.log_head.unwrap().seq, 0);
}

#[tokio::test]
async fn while_the_cak_is_derived_a_narrow_scope_needs_a_rotation() {
    let (_server, ada, bob, vault) = legacy().await;
    let genesis = genesis_for(ada.id(), vault, 1);
    assert_eq!(ada.post_log(vault, &genesis, None).await.status(), 200);

    for scope in [
        Scope::None,
        Scope::Selected(vec![C1]),
        Scope::Selected(Vec::new()),
    ] {
        let body = ada.add_body(vault, &bob, Role::Viewer, scope.clone());
        let cks: Vec<Uuid> = match &scope {
            Scope::Selected(ids) => ids.clone(),
            _ => Vec::new(),
        };
        let resp = ada
            .append(vault, body, Some(grant_keys(bob.id(), false, &cks)))
            .await;
        expect_error(resp, 409, ErrorCode::RotationRequired).await;
    }
    // All is fine, with no CAK of its own (a derived one is never sent).
    let body = ada.add_body(vault, &bob, Role::Editor, Scope::All);
    let resp = ada
        .append(vault, body.clone(), Some(grant_keys(bob.id(), true, &[])))
        .await;
    expect_error(resp, 400, ErrorCode::BadRequest).await;
    ada.append_ok(vault, body, Some(grant_keys(bob.id(), false, &[])))
        .await;
    let grant = grant_of(&bob, vault).await;
    assert_eq!((grant.cak_key_id, grant.wrapped_cak), (1, None));
    // Narrowing him would need a rotation too.
    for scope in [Scope::None, Scope::Selected(vec![C1])] {
        let change = Account::change_body(vault, bob.id(), Role::Editor, scope);
        let resp = ada
            .append(vault, change, Some(grant_keys(bob.id(), false, &[C1])))
            .await;
        expect_error(resp, 409, ErrorCode::RotationRequired).await;
    }
    // A role change is not a narrowing.
    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
    ada.append_ok(vault, change, None).await;
    assert!(!rotation_due(&ada, vault).await);
}

// ---- Change

#[tokio::test]
async fn a_role_only_change_touches_no_keys() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    let before = grant_of(&bob, vault).await;
    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
    let done = ada.append_ok(vault, change, None).await;
    assert!(!done.rotation_due);
    let after = grant_of(&bob, vault).await;
    assert_eq!(after.role, halo_server_api::Role::Viewer);
    assert_eq!(
        (after.wrapped_vk, after.wrapped_cak),
        (before.wrapped_vk, before.wrapped_cak)
    );
    assert!(!rotation_due(&ada, vault).await);
}

#[tokio::test]
async fn a_widening_change_needs_the_new_sealed_keys() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Viewer, Scope::Selected(vec![C1])).await;
    let change = |role, scope| Account::change_body(vault, bob.id(), role, scope);

    // Selected to more ids: the new id's key is needed (the held one isn't).
    let more = Scope::Selected(vec![C1, C2]);
    expect_error(
        ada.append(vault, change(Role::Viewer, more.clone()), None)
            .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    let done = ada
        .append_ok(
            vault,
            change(Role::Viewer, more),
            Some(grant_keys(bob.id(), false, &[C2])),
        )
        .await;
    assert!(!done.rotation_due);
    let ids: Vec<Uuid> = grant_of(&bob, vault)
        .await
        .wrapped_cks
        .iter()
        .map(|c| c.credential_id)
        .collect();
    assert_eq!(ids, [C1, C2]);

    // Selected to All (and Manager): the CAK is needed.
    expect_error(
        ada.append(vault, change(Role::Editor, Scope::All), None)
            .await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    ada.append_ok(
        vault,
        change(Role::Manager, Scope::All),
        Some(grant_keys(bob.id(), true, &[])),
    )
    .await;
    let grant = grant_of(&bob, vault).await;
    assert_eq!(grant.wrapped_cak, Some(Blob(vec![12; 48])));
    assert!(grant.wrapped_cks.is_empty());
    assert!(!rotation_due(&ada, vault).await);
    // A Manager can't have a limited scope.
    let resp = ada
        .append(vault, change(Role::Manager, Scope::None), None)
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
}

#[tokio::test]
async fn a_narrowing_change_drops_keys_and_asks_for_a_rotation() {
    let (server, ada, bob, vault) = setup().await;
    let cy = Account::new(&server, "cy").await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    add(
        &ada,
        vault,
        &cy,
        Role::Editor,
        Scope::Selected(vec![C1, C2]),
    )
    .await;
    assert!(!rotation_due(&ada, vault).await);

    // All to None drops the CAK.
    let to_none = Account::change_body(vault, bob.id(), Role::Editor, Scope::None);
    let done = ada.append_ok(vault, to_none, None).await;
    assert!(done.rotation_due);
    let grant = grant_of(&bob, vault).await;
    assert_eq!(grant.scope, halo_server_api::Scope::None);
    assert_eq!(grant.wrapped_cak, None);
    // Selected to fewer drops the dropped credential's key.
    let fewer = Account::change_body(vault, cy.id(), Role::Editor, Scope::Selected(vec![C2]));
    ada.append_ok(vault, fewer, None).await;
    let ids: Vec<Uuid> = grant_of(&cy, vault)
        .await
        .wrapped_cks
        .iter()
        .map(|c| c.credential_id)
        .collect();
    assert_eq!(ids, [C2]);
    assert!(rotation_due(&cy, vault).await);
}

#[tokio::test]
async fn changing_a_non_member_is_refused() {
    let (_server, ada, bob, vault) = setup().await;
    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
    expect_error(
        ada.append(vault, change, None).await,
        400,
        ErrorCode::LogInvalid,
    )
    .await;
}

#[tokio::test]
async fn adding_a_disabled_user_is_refused() {
    let (server, ada, bob, vault) = setup().await;
    let bob_id = bob.id();
    server
        .state
        .db()
        .run(move |conn| store::set_disabled(conn, bob_id, true))
        .await
        .unwrap();
    let body = ada.add_body(vault, &bob, Role::Viewer, Scope::All);
    let resp = ada
        .append(vault, body, Some(grant_keys(bob.id(), true, &[])))
        .await;
    let err = expect_error(resp, 400, ErrorCode::BadRequest).await;
    assert_eq!(err.message, "that user is disabled");
    assert_eq!(ada.log(vault).await.len(), 1);
    assert!(ada
        .members(vault)
        .await
        .members
        .iter()
        .all(|m| m.user_id != bob.id()));
}

// ---- Remove, leave, the last Manager

/// Bob (Editor, All) in ada's vault, with an overlay and a credential
/// record of his and one of ada's in the vault's records.
async fn vault_with_bob_and_overlays() -> (TestServer, Account, Account, Uuid) {
    let (server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    let (v, b, a) = (vault, bob.id(), ada.id());
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<(), StoreError> {
            for (seq, id, rtype, owner) in [
                (1, "bob-overlay", "overlay", Some(b)),
                (2, "ada-overlay", "overlay", Some(a)),
                (3, "shared", "host", None::<Uuid>),
            ] {
                conn.execute(
                    "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted,
                                          updated_at, owner_id, key_id)
                     VALUES (?1, ?2, ?3, 1, ?4, x'01', 0, 0, ?5, 1)",
                    rusqlite::params![v, id, rtype, seq, owner],
                )?;
            }
            Ok(())
        })
        .unwrap();
    (server, ada, bob, vault)
}

fn record_ids(server: &TestServer, vault: Uuid) -> Vec<String> {
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<Vec<String>, StoreError> {
            let mut stmt =
                conn.prepare("SELECT id FROM records WHERE vault_id = ?1 ORDER BY id")?;
            let rows = stmt.query_map([vault], |row| row.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .unwrap()
}

#[tokio::test]
async fn removing_a_member_ends_their_access_and_asks_for_a_rotation() {
    let (server, ada, bob, vault) = vault_with_bob_and_overlays().await;
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;

    let done = ada
        .append_ok(vault, EntryBody::Remove { user: bob.id() }, None)
        .await;
    assert!(done.rotation_due);
    assert!(bob.vaults().await.vaults.is_empty());
    expect_error(
        bob.get(&format!("/vaults/{vault}/members")).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    let members = ada.members(vault).await;
    assert_eq!(members.members.len(), 1);
    assert!(members.rotation_due);
    // His overlay is gone; ada's overlay and the shared record stay.
    assert_eq!(record_ids(&server, vault), ["ada-overlay", "shared"]);
    assert_eq!(ada.log(vault).await.len(), 3);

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
    assert_quiet(&mut bob_stream).await;
}

#[tokio::test]
async fn leaving_removes_you_the_same_way() {
    let (server, ada, bob, vault) = vault_with_bob_and_overlays().await;
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;

    let resp = bob.leave(vault).await;
    assert_eq!(resp.status(), 204);
    assert!(bob.vaults().await.vaults.is_empty());
    assert!(rotation_due(&ada, vault).await);
    assert_eq!(record_ids(&server, vault), ["ada-overlay", "shared"]);
    let log = ada.log(vault).await;
    assert!(matches!(
        log[2].body(),
        EntryBody::Remove { user } if *user == bob.id()
    ));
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
    // He's no longer a member.
    let again = ada
        .entry_by(&bob, vault, EntryBody::Remove { user: bob.id() })
        .await;
    let resp = bob
        .post(
            &format!("/vaults/{vault}/leave"),
            &halo_server_api::LeaveRequest {
                entry: Blob(again.to_bytes().to_vec()),
            },
        )
        .await;
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn leave_takes_only_your_own_remove() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
    // Ada's entry removing bob isn't a leave.
    let entry = ada.entry(vault, EntryBody::Remove { user: bob.id() }).await;
    let resp = ada
        .post(
            &format!("/vaults/{vault}/leave"),
            &halo_server_api::LeaveRequest {
                entry: Blob(entry.to_bytes().to_vec()),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::BadRequest).await;
    // Neither is an entry that isn't a remove.
    let entry = ada
        .entry(
            vault,
            Account::change_body(vault, bob.id(), Role::Editor, Scope::All),
        )
        .await;
    let resp = ada
        .post(
            &format!("/vaults/{vault}/leave"),
            &halo_server_api::LeaveRequest {
                entry: Blob(entry.to_bytes().to_vec()),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::BadRequest).await;
    assert_eq!(ada.log(vault).await.len(), 2);
}

#[tokio::test]
async fn the_last_manager_cannot_leave_be_removed_or_be_demoted() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    let last = |resp| expect_error(resp, 409, ErrorCode::LastManager);

    last(ada.leave(vault).await).await;
    last(
        ada.append(vault, EntryBody::Remove { user: ada.id() }, None)
            .await,
    )
    .await;
    let demote = Account::change_body(vault, ada.id(), Role::Editor, Scope::All);
    last(ada.append(vault, demote, None).await).await;
    assert_eq!(ada.log(vault).await.len(), 2);
    assert_eq!(ada.vaults().await.vaults.len(), 1);

    // With a second Manager, ada may go.
    let promote = Account::change_body(vault, bob.id(), Role::Manager, Scope::All);
    ada.append_ok(vault, promote, None).await;
    assert_eq!(ada.leave(vault).await.status(), 204);
    assert!(ada.vaults().await.vaults.is_empty());
    assert_eq!(bob.members(vault).await.members.len(), 1);
}

#[tokio::test]
async fn a_viewer_may_leave() {
    let (_server, ada, bob, vault) = setup().await;
    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
    assert_eq!(bob.leave(vault).await.status(), 204);
    assert_eq!(ada.members(vault).await.members.len(), 1);
}

// ---- Streams

#[tokio::test]
async fn every_member_hears_about_a_members_change() {
    let (server, ada, bob, vault) = setup().await;
    let cy = Account::new(&server, "cy").await;
    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
    let mut ada_stream = open_stream(&server, &ada.session).await;
    let mut bob_stream = open_stream(&server, &bob.session).await;
    let mut cy_stream = open_stream(&server, &cy.session).await;

    add(&ada, vault, &cy, Role::Viewer, Scope::All).await;
    let changed = Some(StreamEvent::MembersChanged {
        members_changed: vault,
    });
    assert_eq!(next_event(&mut ada_stream).await, changed);
    assert_eq!(next_event(&mut bob_stream).await, changed);
    // The new member is a member by then.
    assert_eq!(next_event(&mut cy_stream).await, changed);

    let role = Account::change_body(vault, cy.id(), Role::Editor, Scope::All);
    ada.append_ok(vault, role, None).await;
    assert_eq!(next_event(&mut bob_stream).await, changed);
    assert_eq!(next_event(&mut ada_stream).await, changed);
    // A refused entry pokes nobody.
    let refused = EntryBody::Remove {
        user: Uuid::new_v4(),
    };
    assert_eq!(ada.append(vault, refused, None).await.status(), 400);
    assert_quiet(&mut ada_stream).await;
}

// ---- Personal key

/// The Personal Key is derived on each device; the server has no route for it.
#[tokio::test]
async fn the_server_keeps_no_personal_key() {
    let (_server, ada, _bob, vault) = setup().await;
    let resp = ada
        .put(
            &format!("/vaults/{vault}/me/personal-key"),
            &serde_json::json!({ "wrapped_pk": "Bw" }),
        )
        .await;
    assert!(
        resp.status() == 404 || resp.status() == 405,
        "{}",
        resp.status()
    );
}

#[tokio::test]
async fn user_search_leaves_out_users_whose_keys_were_reset() {
    let (server, ada, bob, _) = setup().await;
    assert_eq!(ada.search("bo").await.len(), 1);
    halo_server::admin::reset_keys(
        &server.state,
        &halo_server::audit::AuditActor::cli(),
        bob.id(),
    )
    .await
    .unwrap();
    assert!(ada.search("bo").await.is_empty());
}

//! `/vaults` against an in-process server.

mod common;

use common::{client, create_vault_response_at, expect_error, sign_in};
use halo_server::testing::{TestServer, TestUser};
use halo_server::StoreError;
use halo_server_api::{
    Blob, ChangesResponse, CreateVaultRequest, ErrorCode, PushRequest, PushResponse, PushResult,
    RecordIn, Role, Scope, SignInResponse, VaultList, VaultSummary, MAX_BODY_BYTES,
    MAX_CHANGES_BYTES,
};
use reqwest::StatusCode;
use uuid::Uuid;

struct Client {
    server_api: String,
    access: String,
    session: SignInResponse,
}

impl Client {
    async fn new(server: &TestServer, user: &TestUser) -> Client {
        let session = sign_in(server, user).await;
        Client {
            server_api: server.api(""),
            access: session.access.clone(),
            session,
        }
    }

    async fn create(&self, id: Uuid) -> reqwest::Response {
        create_vault_response_at(&self.server_api, &self.session, id).await
    }

    async fn list(&self) -> VaultList {
        client()
            .get(format!("{}/vaults", self.server_api))
            .bearer_auth(&self.access)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn push(&self, vault: Uuid, records: Vec<RecordIn>) -> reqwest::Response {
        client()
            .post(format!("{}/vaults/{vault}/records", self.server_api))
            .bearer_auth(&self.access)
            .json(&PushRequest { records })
            .send()
            .await
            .unwrap()
    }

    async fn push_ok(&self, vault: Uuid, records: Vec<RecordIn>) -> Vec<PushResult> {
        let resp = self.push(vault, records).await;
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json::<PushResponse>().await.unwrap().results
    }

    async fn changes(&self, vault: Uuid, query: &str) -> reqwest::Response {
        client()
            .get(format!("{}/vaults/{vault}/changes{query}", self.server_api))
            .bearer_auth(&self.access)
            .send()
            .await
            .unwrap()
    }

    async fn changes_ok(&self, vault: Uuid, query: &str) -> ChangesResponse {
        let resp = self.changes(vault, query).await;
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json().await.unwrap()
    }

    async fn delete(&self, vault: &str) -> reqwest::Response {
        client()
            .delete(format!("{}/vaults/{vault}", self.server_api))
            .bearer_auth(&self.access)
            .send()
            .await
            .unwrap()
    }
}

fn record(id: &str, base_seq: u64, body: u8) -> RecordIn {
    RecordIn {
        id: id.into(),
        rtype: "host".into(),
        schema: 1,
        base_seq,
        envelope: Blob(vec![body; 16]),
        deleted: false,
        key_id: 1,
    }
}

async fn two_users(server: &TestServer) -> (Client, Client) {
    let ada = server.add_user("ada", "password-1").await;
    let bob = server.add_user("bob", "password-2").await;
    (
        Client::new(server, &ada).await,
        Client::new(server, &bob).await,
    )
}

#[tokio::test]
async fn create_lists_my_vault_with_an_owner_grant() {
    let server = TestServer::start().await;
    let (ada, bob) = two_users(&server).await;
    let id = Uuid::new_v4();
    let resp = ada.create(id).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: VaultSummary = resp.json().await.unwrap();
    assert_eq!(created.id, id);
    assert_eq!(created.grant.role, Role::Manager);
    assert_eq!(created.grant.scope, Scope::All);
    assert_eq!(created.grant.wrapped_vk, Blob(vec![1; 32]));
    assert_eq!(ada.list().await.vaults, vec![created.clone()]);
    assert!(bob.list().await.vaults.is_empty());
    // Mine and live: "resume" with what the server has.
    let err = expect_error(ada.create(id).await, 409, ErrorCode::VaultExists).await;
    assert_eq!(err.vault.as_deref(), Some(&created));
    // Someone else's: pick another id.
    let err = expect_error(bob.create(id).await, 409, ErrorCode::VaultIdUnavailable).await;
    assert!(err.vault.is_none());
    let resp = client()
        .post(server.api("/vaults"))
        .bearer_auth(&ada.access)
        .json(&CreateVaultRequest {
            id: Uuid::new_v4(),
            genesis: Blob(Vec::new()),
            wrapped_vk: Blob::default(),
            wrapped_cak: Blob(Vec::new()),
        })
        .send()
        .await
        .unwrap();
    expect_error(resp, 400, ErrorCode::BadRequest).await;
    let resp = client().get(server.api("/vaults")).send().await.unwrap();
    expect_error(resp, 401, ErrorCode::Unauthorized).await;
}

#[tokio::test]
async fn push_assigns_seqs_and_reports_conflicts() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    let results = ada
        .push_ok(
            vault,
            vec![record("a", 0, 1), record("b", 0, 2), record("c", 0, 3)],
        )
        .await;
    let seqs: Vec<u64> = results
        .iter()
        .map(|r| match r {
            PushResult::Ok { seq, .. } => *seq,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(seqs, [1, 2, 3]);
    // b at seq 2 with a stale base 0: conflict carrying the server copy.
    let results = ada
        .push_ok(vault, vec![record("b", 0, 9), record("a", 1, 4)])
        .await;
    match &results[0] {
        PushResult::Conflict { id, server } => {
            assert_eq!(id, "b");
            assert_eq!(server.seq, 2);
            assert_eq!(server.envelope, Blob(vec![2; 16]));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        results[1],
        PushResult::Ok {
            id: "a".into(),
            seq: 4
        }
    );
    let mut tombstone = record("c", 3, 0);
    tombstone.deleted = true;
    tombstone.envelope = Blob::default();
    ada.push_ok(vault, vec![tombstone]).await;

    let page = ada.changes_ok(vault, "").await;
    let seen: Vec<(&str, u64, bool)> = page
        .records
        .iter()
        .map(|r| (r.id.as_str(), r.seq, r.deleted))
        .collect();
    assert_eq!(seen, [("b", 2, false), ("a", 4, false), ("c", 5, true)]);
    assert_eq!((page.next_cursor, page.more), (5, false));
    let page = ada.changes_ok(vault, "?cursor=2&limit=1").await;
    assert_eq!(page.records[0].id, "a");
    assert_eq!((page.next_cursor, page.more), (4, true));
    let page = ada.changes_ok(vault, "?cursor=5").await;
    assert!(page.records.is_empty());
    assert_eq!(page.next_cursor, 5);
    // Every page carries the store epoch, the same until a restore.
    let epoch = page.store_epoch.clone().expect("an epoch");
    assert_eq!(epoch.len(), 32);
    assert_eq!(ada.changes_ok(vault, "").await.store_epoch, Some(epoch));
    let resp = ada.changes(vault, "?cursor=minus-one").await;
    expect_error(resp, 400, ErrorCode::BadRequest).await;
}

#[tokio::test]
async fn changes_page_at_most_500_and_batches_hold_200() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    for batch in 0..3 {
        let records = (0..200)
            .map(|i| record(&format!("r{batch}-{i}"), 0, 1))
            .collect();
        ada.push_ok(vault, records).await;
    }
    let page = ada.changes_ok(vault, "?limit=100000").await;
    assert_eq!(page.records.len(), 500);
    assert_eq!((page.next_cursor, page.more), (500, true));
    let page = ada.changes_ok(vault, "?cursor=500&limit=0").await;
    assert_eq!(page.records.len(), 1);
    let too_many = (0..201).map(|i| record(&format!("x{i}"), 0, 1)).collect();
    expect_error(
        ada.push(vault, too_many).await,
        400,
        ErrorCode::TooManyRecords,
    )
    .await;
    let bad_id = vec![record("", 0, 1)];
    expect_error(ada.push(vault, bad_id).await, 400, ErrorCode::BadRequest).await;
}

/// Final review M3: a page of large records stops at about 8 MiB of
/// envelopes (clients refuse replies over 64 MiB), always with one record.
#[tokio::test]
async fn changes_pages_stop_at_8_mib_of_envelopes() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    let mib = 1024 * 1024;
    let large = |id: String, size: usize| RecordIn {
        envelope: Blob(vec![3; size]),
        ..record(&id, 0, 0)
    };
    // 12 records of 1.5 MiB, in batches under the 16 MiB body limit.
    for batch in 0..3 {
        let records = (0..4)
            .map(|i| large(format!("big{batch}-{i}"), 3 * mib / 2))
            .collect();
        ada.push_ok(vault, records).await;
    }
    // One record bigger than a page.
    ada.push_ok(vault, vec![large("huge".into(), 9 * mib)])
        .await;
    let mut cursor = 0;
    let mut sizes = Vec::new();
    loop {
        let page = ada.changes_ok(vault, &format!("?cursor={cursor}")).await;
        let bytes: usize = page
            .records
            .iter()
            .map(|r| r.envelope.as_bytes().len())
            .sum();
        assert!(!page.records.is_empty());
        assert!(
            bytes <= MAX_CHANGES_BYTES || page.records.len() == 1,
            "{bytes}"
        );
        assert_eq!(page.next_cursor, page.records.last().unwrap().seq);
        sizes.push(page.records.len());
        cursor = page.next_cursor;
        if !page.more {
            break;
        }
    }
    assert_eq!(sizes, [5, 5, 2, 1]);
    assert_eq!(cursor, 13);
}

#[tokio::test]
async fn bodies_over_16_mib_are_refused() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    // One envelope whose base64 alone passes the limit.
    let mut huge = record("big", 0, 1);
    huge.envelope = Blob(vec![1; MAX_BODY_BYTES * 3 / 4 + 16]);
    expect_error(
        ada.push(vault, vec![huge]).await,
        413,
        ErrorCode::PayloadTooLarge,
    )
    .await;
    // Just under the limit in total is accepted.
    let mut big = record("big", 0, 1);
    big.envelope = Blob(vec![1; MAX_BODY_BYTES * 3 / 4 - 4096]);
    let results = ada.push_ok(vault, vec![big]).await;
    assert!(matches!(results[0], PushResult::Ok { seq: 1, .. }));
}

#[tokio::test]
async fn other_users_see_nothing_and_only_the_owner_deletes() {
    let server = TestServer::start().await;
    let (ada, bob) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    ada.push_ok(vault, vec![record("a", 0, 1)]).await;
    expect_error(bob.changes(vault, "").await, 404, ErrorCode::NotFound).await;
    expect_error(
        bob.push(vault, vec![record("a", 1, 2)]).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    expect_error(
        bob.delete(&vault.to_string()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    expect_error(ada.delete("not-a-uuid").await, 404, ErrorCode::NotFound).await;

    // Give bob a viewer grant (slice 3 does this through the API).
    let bob_id = server
        .state
        .db()
        .run_blocking(|conn| halo_server::store::find_user_by_name(conn, "bob"))
        .unwrap()
        .unwrap()
        .id;
    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<usize, StoreError> {
            Ok(conn.execute(
                "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
                 VALUES (?1, ?2, 'viewer', '\"all\"', x'01', 0)",
                [vault, bob_id],
            )?)
        })
        .unwrap();
    assert_eq!(bob.changes_ok(vault, "").await.records.len(), 1);
    // A viewer's push is refused per record, not as a request.
    assert_eq!(
        bob.push_ok(vault, vec![record("a", 1, 2)]).await,
        [PushResult::Forbidden { id: "a".into() }]
    );
    expect_error(
        bob.delete(&vault.to_string()).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    assert_eq!(bob.list().await.vaults[0].grant.role, Role::Viewer);
}

#[tokio::test]
async fn deleting_a_vault_erases_it_and_only_its_owner_can_recreate_it() {
    let server = TestServer::start().await;
    let (ada, bob) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    ada.push_ok(vault, vec![record("a", 0, 1), record("b", 0, 1)])
        .await;
    let resp = ada.delete(&vault.to_string()).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(ada.list().await.vaults.is_empty());
    expect_error(ada.changes(vault, "").await, 404, ErrorCode::NotFound).await;
    expect_error(
        ada.delete(&vault.to_string()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    let left: i64 = server
        .state
        .db()
        .run_blocking(move |conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM records WHERE vault_id = ?1",
                [vault],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(left, 0);

    // Someone else can't take the id over.
    expect_error(bob.create(vault).await, 409, ErrorCode::VaultIdUnavailable).await;
    // Moving the same vault here again re-creates it; seq carries on.
    let resp = ada.create(vault).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let again: VaultSummary = resp.json().await.unwrap();
    assert_eq!((again.id, again.grant.role), (vault, Role::Manager));
    assert_eq!(ada.list().await.vaults, vec![again]);
    let page = ada.changes_ok(vault, "").await;
    assert!(page.records.is_empty());
    assert_eq!(page.head, 2);
    let results = ada.push_ok(vault, vec![record("a", 0, 2)]).await;
    assert_eq!(
        results[0],
        PushResult::Ok {
            id: "a".into(),
            seq: 3
        }
    );
}

#[tokio::test]
async fn a_cursor_past_the_head_is_refused_with_the_head() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    assert_eq!(ada.changes_ok(vault, "").await.head, 0);
    ada.push_ok(vault, vec![record("a", 0, 1), record("b", 0, 1)])
        .await;
    let page = ada.changes_ok(vault, "?cursor=2").await;
    assert_eq!((page.head, page.next_cursor), (2, 2));
    // The client's cursor came from before the server went back to a backup.
    let err = expect_error(
        ada.changes(vault, "?cursor=7").await,
        409,
        ErrorCode::CursorAhead,
    )
    .await;
    assert_eq!(err.head, Some(2));
    let page = ada.changes_ok(vault, "?cursor=0").await;
    assert_eq!(page.records.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_pushes_get_unique_contiguous_seqs() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let ada = std::sync::Arc::new(ada);
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    let mut tasks = Vec::new();
    for writer in 0..16 {
        let ada = ada.clone();
        tasks.push(tokio::spawn(async move {
            let records = (0..5)
                .map(|i| record(&format!("w{writer}-{i}"), 0, 1))
                .collect();
            ada.push_ok(vault, records).await
        }));
    }
    let mut seqs = Vec::new();
    for task in tasks {
        let results = task.await.unwrap();
        let batch: Vec<u64> = results
            .iter()
            .map(|r| match r {
                PushResult::Ok { seq, .. } => *seq,
                other => panic!("{other:?}"),
            })
            .collect();
        // One batch is one transaction: its seqs are consecutive.
        assert!(batch.windows(2).all(|w| w[1] == w[0] + 1), "{batch:?}");
        seqs.extend(batch);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=80).collect::<Vec<u64>>());
    let page = ada.changes_ok(vault, "").await;
    assert_eq!((page.records.len(), page.head), (80, 80));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_delete_racing_pushes_leaves_nothing_behind() {
    let server = TestServer::start().await;
    let (ada, _) = two_users(&server).await;
    let ada = std::sync::Arc::new(ada);
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    let mut pushes = Vec::new();
    for writer in 0..8 {
        let ada = ada.clone();
        pushes.push(tokio::spawn(async move {
            let resp = ada
                .push(vault, vec![record(&format!("w{writer}"), 0, 1)])
                .await;
            resp.status().as_u16()
        }));
    }
    let deleted = ada.delete(&vault.to_string()).await.status();
    assert_eq!(deleted, StatusCode::NO_CONTENT);
    for push in pushes {
        // Each push either landed before the delete or found no vault.
        let status = push.await.unwrap();
        assert!(status == 200 || status == 404, "{status}");
    }
    let left: i64 = server
        .state
        .db()
        .run_blocking(move |conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM records WHERE vault_id = ?1",
                [vault],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(left, 0);
    expect_error(ada.changes(vault, "").await, 404, ErrorCode::NotFound).await;
}

#[tokio::test]
async fn listing_and_changes_report_the_stored_key_ids_and_log_head() {
    let server = TestServer::start().await;
    let (ada, _bob) = two_users(&server).await;
    let vault = Uuid::new_v4();
    ada.create(vault).await;
    ada.push_ok(vault, vec![record("b", 0, 1)]).await;
    server
        .state
        .db()
        .run_blocking(move |conn| halo_server::store::set_vault_key_id(conn, vault, 3))
        .unwrap();
    let mut under_key_3 = record("a", 0, 1);
    under_key_3.key_id = 3;
    ada.push_ok(vault, vec![under_key_3]).await;
    let page = ada.changes_ok(vault, "").await;
    let keys: Vec<(&str, u32)> = page
        .records
        .iter()
        .map(|r| (r.id.as_str(), r.key_id))
        .collect();
    assert_eq!(keys, [("b", 1), ("a", 3)]);

    server
        .state
        .db()
        .run_blocking(move |conn| -> Result<usize, StoreError> {
            Ok(conn.execute(
                "UPDATE grants SET key_id = 4, cak_key_id = 2, wrapped_cak = x'0c'
                 WHERE vault_id = ?1",
                [vault],
            )? + conn.execute("UPDATE vaults SET rotation_due = 9 WHERE id = ?1", [vault])?)
        })
        .unwrap();
    let listed = ada.list().await.vaults.remove(0);
    assert_eq!((listed.grant.key_id, listed.grant.cak_key_id), (4, 2));
    assert_eq!(listed.grant.wrapped_cak, Some(Blob(vec![0x0c])));
    assert!(listed.rotation_due);
    // The head is the genesis the vault was created with.
    let genesis = common::genesis_for(ada.session.user_id, vault, 2);
    assert_eq!(
        listed.log_head,
        Some(halo_server_api::LogHead {
            seq: 0,
            hash: Blob(genesis.hash().to_vec()),
        })
    );
}

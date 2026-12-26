//! The shared-vault client against the in-process server: every new
//! [`ApiClient`] call and its typed errors, push `key_id`s, `stale_key` and
//! `forbidden` reports, and the driver's handling of `members_changed` and
//! `rekeyed`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{eventually, quick, FakeEngine, Member, Observer};
use halo_server::testing::TestServer;
use halo_server_api::{
    Blob, ErrorCode, LeaveRequest, PushRequest, RecordIn, StartRotationRequest, API_VERSION,
    API_VERSION_HEADER,
};
use halo_sync_http::{
    pull, push, ApiClient, ClientError, ServerState, ServerSync, ServerUrl, SyncError, SyncState,
    VaultEvent,
};
use halo_vault_log::EntryBody;
use tokio::runtime::Handle;
use uuid::Uuid;

fn record(id: &str, key_id: u32) -> RecordIn {
    RecordIn {
        id: id.into(),
        rtype: "node".into(),
        schema: 2,
        base_seq: 0,
        envelope: Blob(vec![9; 8]),
        deleted: false,
        key_id,
    }
}

async fn expect_code<T: std::fmt::Debug>(
    result: Result<T, ClientError>,
    code: ErrorCode,
) -> ClientError {
    let err = result.expect_err("the call should fail");
    assert_eq!(err.code(), Some(code), "{err:?}");
    err
}

#[tokio::test]
async fn user_search_log_and_members() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    // No key pair: never listed.
    server.add_user("bruno", "password-1").await;
    let vault = ada.create_vault().await;

    let found = ada.api.users(ada.access(), "BE").await.unwrap().users;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id, found[0].username.as_str()), (bea.id(), "bea"));
    assert_eq!(
        found[0].public_ed25519.as_bytes(),
        &bea.keys.public().ed25519[..]
    );
    // Reserved characters are escaped, not interpreted.
    assert!(ada
        .api
        .users(ada.access(), "b&q=a/%")
        .await
        .unwrap()
        .users
        .is_empty());

    let added = ada.add_viewer(vault, &bea).await;
    assert!(!added.rotation_due);
    let state = ada.state(vault).await;
    assert_eq!(added.head.seq, state.head_seq);

    let all = ada.api.log(ada.access(), vault, None).await.unwrap();
    assert_eq!(all.entries.len(), 2);
    let tail = ada
        .api
        .log(ada.access(), vault, Some(state.head_seq - 1))
        .await
        .unwrap();
    assert_eq!(tail.entries, all.entries[1..]);
    let none = ada
        .api
        .log(ada.access(), vault, Some(state.head_seq))
        .await
        .unwrap();
    assert!(none.entries.is_empty());

    let members = ada.api.members(ada.access(), vault).await.unwrap();
    assert_eq!(members.key_id, 1);
    assert!(!members.rotation_due);
    let names: Vec<&str> = members
        .members
        .iter()
        .map(|m| m.username.as_str())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"ada") && names.contains(&"bea"));

    // A user who isn't a member can't read any of it.
    let cy = Member::new(&server, "cy").await;
    expect_code(
        cy.api.members(cy.access(), vault).await,
        ErrorCode::NotFound,
    )
    .await;
}

#[tokio::test]
async fn a_stale_log_entry_is_a_conflict_with_the_servers_head() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    let cy = Member::new(&server, "cy").await;
    let vault = ada.create_vault().await;
    // Built on the head both entries share; the second is then stale.
    let body = |m: &Member| EntryBody::Add {
        user: m.id(),
        keys: common::log_keys(&m.keys),
        role: halo_vault_log::Role::Viewer,
        scope: halo_vault_log::Scope::All,
        ck_commits: Vec::new(),
        via_rules: Vec::new(),
    };
    let first = ada.entry(vault, body(&bea)).await;
    let second = ada.entry(vault, body(&cy)).await;
    let request =
        |entry: &halo_vault_log::LogEntry, user: &Member| halo_server_api::AppendLogRequest {
            escrow: None,
            entry: common::blob(entry),
            grant: Some(halo_server_api::GrantKeys {
                user_id: user.id(),
                wrapped_vk: Blob(vec![11; 48]),
                wrapped_cak: Some(Blob(vec![12; 48])),
                wrapped_cks: Vec::new(),
            }),
        };
    let head = ada
        .api
        .append_log(ada.access(), vault, &request(&first, &bea))
        .await
        .unwrap()
        .head;
    let err = expect_code(
        ada.api
            .append_log(ada.access(), vault, &request(&second, &cy))
            .await,
        ErrorCode::LogConflict,
    )
    .await;
    assert_eq!(err.status(), Some(409));
    assert_eq!(err.log_head(), Some(&head));
    assert_eq!(err.ids(), None);
}

#[tokio::test]
async fn leaving() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    let vault = ada.create_vault().await;
    ada.add_viewer(vault, &bea).await;

    let entry = bea.entry(vault, EntryBody::Remove { user: bea.id() }).await;
    bea.api
        .leave(
            bea.access(),
            vault,
            &LeaveRequest {
                entry: common::blob(&entry),
            },
        )
        .await
        .unwrap();
    let members = ada.api.members(ada.access(), vault).await.unwrap();
    assert_eq!(members.members.len(), 1);
    assert!(members.rotation_due);
    expect_code(
        bea.api.members(bea.access(), vault).await,
        ErrorCode::NotFound,
    )
    .await;
}

#[tokio::test]
async fn rotation_calls_and_their_errors() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    let cy = Member::new(&server, "cy").await;
    let vault = ada.create_vault().await;
    ada.add_viewer(vault, &bea).await;
    ada.api
        .push(
            ada.access(),
            vault,
            &PushRequest {
                records: vec![record("r1", 1), record("r2", 1)],
            },
        )
        .await
        .unwrap();

    // Non-members get not_found from every rotation endpoint.
    let state = ada.state(vault).await;
    let start = StartRotationRequest {
        new_key_id: 2,
        base_seq: state.head_seq,
    };
    expect_code(
        cy.api.start_rotation(cy.access(), vault, &start).await,
        ErrorCode::NotFound,
    )
    .await;
    expect_code(
        cy.api
            .abandon_rotation(cy.access(), vault, Uuid::new_v4())
            .await,
        ErrorCode::NotFound,
    )
    .await;

    // One rotation at a time; deleting it frees the slot.
    let first = ada.start_rotation(vault).await;
    expect_code(
        ada.api.start_rotation(ada.access(), vault, &start).await,
        ErrorCode::RotationOpen,
    )
    .await;
    ada.api
        .abandon_rotation(ada.access(), vault, first)
        .await
        .unwrap();

    // A record edited after it was staged: changed_since_stage names it.
    let rotation = ada.start_rotation(vault).await;
    ada.stage_live(vault, rotation).await;
    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    let r1 = changes.records.iter().find(|r| r.id == "r1").unwrap();
    let mut edit = record("r1", 1);
    edit.base_seq = r1.seq;
    ada.api
        .push(
            ada.access(),
            vault,
            &PushRequest {
                records: vec![edit],
            },
        )
        .await
        .unwrap();
    let request = ada.commit_request(vault, &[]).await;
    let err = expect_code(
        ada.api
            .commit_rotation(ada.access(), vault, rotation, &request)
            .await,
        ErrorCode::ChangedSinceStage,
    )
    .await;
    assert_eq!(err.ids(), Some(&["r1".to_owned()][..]));
    assert_eq!(err.log_head(), None);

    // Stage again from the new versions and commit: the key generation moves.
    ada.stage_live(vault, rotation).await;
    let done = ada
        .api
        .commit_rotation(ada.access(), vault, rotation, &request)
        .await
        .unwrap();
    assert_eq!(done.key_id, 2);
    assert_eq!(ada.state(vault).await.head_seq, done.head.seq);
    let members = ada.api.members(ada.access(), vault).await.unwrap();
    assert_eq!(members.key_id, 2);
    // The old key generation is refused now that the vault is at 2.
    let err = expect_code(
        ada.api.start_rotation(ada.access(), vault, &start).await,
        ErrorCode::BadRequest,
    )
    .await;
    assert!(err.log_head().is_none());
}

#[tokio::test]
async fn a_busy_database_is_unavailable() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"code":"unavailable","message":"the database is busy"}"#;
            let reply = format!(
                "HTTP/1.1 503 Service Unavailable\r\n{API_VERSION_HEADER}: {API_VERSION}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
    let err = api.members("token", Uuid::new_v4()).await.unwrap_err();
    assert!(err.is_unavailable());
    assert_eq!(err.status(), Some(503));
    // Not "offline": the server answered. The driver retries it with backoff
    // like any other failed call.
    assert!(!err.is_offline());
}

#[tokio::test]
async fn pushes_carry_the_records_key_id_and_report_stale_keys() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let mac = ada.session(&server);
    let engine = FakeEngine::default();

    engine.edit("r1", b"one");
    let sent = push(&mac, vault, &engine).await.unwrap();
    assert_eq!(sent.sent, 1);
    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    assert_eq!(changes.records[0].key_id, 1);

    assert_eq!(ada.rotate(vault, &[]).await, 2);

    // Still sealed under key 1: refused, reported, and still pending.
    engine.edit("r1", b"two");
    let sent = push(&mac, vault, &engine).await.unwrap();
    assert_eq!(
        (sent.sent, sent.stale_key, sent.stale_key_id),
        (0, 1, Some(2))
    );
    assert_eq!(engine.inner.lock().unwrap().stale, [("r1".to_owned(), 2)]);
    assert_eq!(engine.pending_count(), 1);

    // Under key 2 it goes through.
    engine.set_key_id(2);
    let sent = push(&mac, vault, &engine).await.unwrap();
    assert_eq!((sent.sent, sent.stale_key), (1, 0));
    let changes = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    assert_eq!(changes.records[0].key_id, 2);
    assert_eq!(engine.pending_count(), 0);

    // A key from the future is forbidden, reported once, and not offered
    // again in the same call.
    engine.set_key_id(9);
    engine.edit("r1", b"three");
    let sent = push(&mac, vault, &engine).await.unwrap();
    assert_eq!((sent.sent, sent.forbidden), (0, 1));
    assert_eq!(engine.inner.lock().unwrap().forbidden, ["r1"]);
    assert_eq!(engine.pending_count(), 1);
}

#[tokio::test]
async fn a_viewers_edit_is_reported_forbidden_and_stays_pending() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    let vault = ada.create_vault().await;
    ada.add_viewer(vault, &bea).await;
    let engine = FakeEngine::default();
    engine.edit("r1", b"mine");
    engine.edit("r2", b"mine too");

    let sent = push(&bea.session(&server), vault, &engine).await.unwrap();
    assert_eq!((sent.sent, sent.forbidden), (0, 2));
    let reported = engine.inner.lock().unwrap().forbidden.clone();
    assert_eq!(reported, ["r1", "r2"]);
    assert_eq!(engine.pending_count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn members_changed_and_rekeyed_reach_the_observer_in_order() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let bea = Member::new(&server, "bea").await;
    let vault = ada.create_vault().await;
    ada.add_viewer(vault, &bea).await;

    let observer = Arc::new(Observer::default());
    let engine = Arc::new(FakeEngine::default());
    engine.hold_key(1);
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&server),
        observer.clone(),
        quick(),
    );
    sync.add_vault(vault, engine.clone());
    eventually("synced", || sync.state() == SyncState::Synced).await;
    engine.edit("r1", b"one");
    sync.local_change(vault);
    eventually("r1 is on the server", || {
        engine.pending_count() == 0 && sync.vault_state(vault) == Some(SyncState::Synced)
    })
    .await;

    // Removing bea in the rotation: members_changed, then rekeyed.
    assert_eq!(ada.rotate(vault, &[bea.id()]).await, 2);
    eventually("the rekey", || {
        observer
            .events()
            .contains(&VaultEvent::Rekeyed { key_id: 2 })
    })
    .await;
    assert_eq!(
        observer.events(),
        [
            VaultEvent::MembersChanged,
            VaultEvent::Rekeyed { key_id: 2 }
        ]
    );
    assert!(observer.events.lock().unwrap().iter().all(|e| e.0 == vault));

    // A later add is a members_changed alone.
    ada.add_viewer(vault, &bea).await;
    eventually("members_changed", || observer.events().len() == 3).await;
    assert_eq!(observer.events()[2], VaultEvent::MembersChanged);
    sync.stop();
}

fn cursors(engine: &FakeEngine) -> Vec<u64> {
    engine
        .inner
        .lock()
        .unwrap()
        .saved
        .iter()
        .map(|s| ServerState::decode(Some(s)).cursor)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rekey_pauses_the_vault_until_the_keys_arrive_then_pulls_from_zero() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let observer = Arc::new(Observer::default());
    let engine = Arc::new(FakeEngine::default());
    engine.hold_key(1);
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&server),
        observer.clone(),
        quick(),
    );
    sync.add_vault(vault, engine.clone());
    eventually("synced", || sync.state() == SyncState::Synced).await;
    engine.edit("r1", b"one");
    sync.local_change(vault);
    eventually("r1 pushed", || engine.pending_count() == 0).await;

    // Another device rotates the key (the server always sends members_changed
    // first).
    assert_eq!(ada.rotate(vault, &[]).await, 2);
    eventually("the rekey", || {
        observer.events().last() == Some(&VaultEvent::Rekeyed { key_id: 2 })
    })
    .await;

    // Our own push may have been pulled back; what matters is what follows.
    let applied_before = engine.applied().len();

    // The engine doesn't have key 2: edits wait, pulls too, however often poked.
    engine.edit("r2", b"two");
    sync.local_change(vault);
    sync.sync_now(Some(vault));
    sync.keys_changed(vault);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    assert!(on_server.records.iter().all(|r| r.id != "r2"));
    assert_eq!(engine.pending_count(), 1);
    assert_eq!(engine.applied().len(), applied_before);

    // The keys arrive: the cursor goes back to 0, everything is pulled, and
    // the held-back edit goes out under the new key.
    let saves_before = engine.inner.lock().unwrap().saved.len();
    engine.set_key_id(2);
    engine.hold_key(2);
    sync.keys_changed(vault);
    eventually("r2 is on the server", || {
        engine.pending_count() == 0 && engine.applied()[applied_before..].contains(&"r1".to_owned())
    })
    .await;
    let after = cursors(&engine).split_off(saves_before);
    assert_eq!(after[0], 0, "the cursor was reset first: {after:?}");
    assert!(*after.last().unwrap() > 0);
    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    let r2 = on_server.records.iter().find(|r| r.id == "r2").unwrap();
    assert_eq!(r2.key_id, 2);
    sync.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_key_observer_can_supply_the_key_synchronously() {
    struct SupplyKey {
        sync: std::sync::OnceLock<std::sync::Weak<ServerSync>>,
        engine: Arc<FakeEngine>,
    }
    impl halo_sync_http::SyncObserver for SupplyKey {
        fn server_state(&self, _: SyncState) {}
        fn vault_state(&self, _: Uuid, _: SyncState) {}
        fn vault_gone(&self, _: Uuid) {}
        fn vault_event(&self, vault: Uuid, event: VaultEvent) {
            if let VaultEvent::StaleKey { key_id } = event {
                self.engine.set_key_id(key_id);
                self.engine.hold_key(key_id);
                self.sync
                    .get()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .keys_changed(vault);
            }
        }
    }

    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    assert_eq!(ada.rotate(vault, &[]).await, 2);
    let engine = Arc::new(FakeEngine::default());
    engine.hold_key(1);
    engine.edit("r1", b"one");
    let observer = Arc::new(SupplyKey {
        sync: std::sync::OnceLock::new(),
        engine: engine.clone(),
    });
    let sync = Arc::new(ServerSync::start(
        &Handle::current(),
        ada.session(&server),
        observer.clone(),
        quick(),
    ));
    observer.sync.set(Arc::downgrade(&sync)).unwrap();
    // Let the initial ready poke finish before adding the worker.
    eventually("ready", || sync.state() == SyncState::Synced).await;
    sync.add_vault(vault, engine.clone());
    eventually("retried with supplied key", || engine.pending_count() == 0).await;
    assert_eq!(engine.inner.lock().unwrap().stale, [("r1".to_owned(), 2)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_key_result_pauses_the_vault_like_a_rekey() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    assert_eq!(ada.rotate(vault, &[]).await, 2);

    // This device missed the rekey: it is still on key 1.
    let observer = Arc::new(Observer::default());
    let engine = Arc::new(FakeEngine::default());
    engine.hold_key(1);
    engine.edit("r1", b"one");
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&server),
        observer.clone(),
        quick(),
    );
    sync.add_vault(vault, engine.clone());
    eventually("the stale key", || {
        observer.events() == [VaultEvent::StaleKey { key_id: 2 }]
    })
    .await;
    assert_eq!(engine.inner.lock().unwrap().stale, [("r1".to_owned(), 2)]);

    // Paused: nothing more goes out, however it is poked.
    sync.local_change(vault);
    sync.sync_now(Some(vault));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(engine.inner.lock().unwrap().stale.len(), 1);
    assert_eq!(engine.pending_count(), 1);

    engine.set_key_id(2);
    engine.hold_key(2);
    sync.keys_changed(vault);
    eventually("r1 is on the server", || engine.pending_count() == 0).await;
    let on_server = ada.api.changes(ada.access(), vault, 0, 100).await.unwrap();
    assert_eq!(on_server.records[0].key_id, 2);
    sync.stop();
}

#[tokio::test]
async fn pulling_after_a_rotation_returns_the_resealed_records() {
    // The plain loops keep working across a rotation (the key check lives in
    // the driver): a pull from 0 yields every live record.
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let mac = ada.session(&server);
    let a = FakeEngine::default();
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();
    ada.rotate(vault, &[]).await;
    let b = FakeEngine::default();
    let got = pull(&mac, vault, &b).await.unwrap();
    assert_eq!(got.saved, 1);
    assert_eq!(b.envelope("r1").unwrap(), vec![7; 8]);
}

#[tokio::test]
async fn a_pull_stops_at_records_under_a_key_the_engine_lacks() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let mac = ada.session(&server);
    let a = FakeEngine::default();
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();
    assert_eq!(ada.rotate(vault, &[]).await, 2);

    // A device still on key 1 must not apply what it can't open.
    let b = FakeEngine::default();
    b.hold_key(1);
    assert_eq!(
        pull(&mac, vault, &b).await.unwrap_err(),
        SyncError::NewKey { key_id: 2 }
    );
    assert!(b.applied().is_empty());
    assert!(
        cursors(&b).iter().all(|c| *c == 0),
        "the cursor didn't move"
    );
    b.hold_key(2);
    assert_eq!(pull(&mac, vault, &b).await.unwrap().saved, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_missed_the_rekey_hears_of_it_from_its_first_pull() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let mac = ada.session(&server);
    let a = FakeEngine::default();
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();
    assert_eq!(ada.rotate(vault, &[]).await, 2);

    // Offline during the rotation, this device starts up on key 1.
    let observer = Arc::new(Observer::default());
    let engine = Arc::new(FakeEngine::default());
    engine.hold_key(1);
    let sync = ServerSync::start(
        &Handle::current(),
        ada.session(&server),
        observer.clone(),
        quick(),
    );
    sync.add_vault(vault, engine.clone());
    eventually("told of the rekey", || {
        observer
            .events()
            .contains(&VaultEvent::Rekeyed { key_id: 2 })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        engine.applied().is_empty(),
        "nothing applied under old keys"
    );

    engine.set_key_id(2);
    engine.hold_key(2);
    sync.keys_changed(vault);
    eventually("the records arrive", || {
        engine.applied().contains(&"r1".to_owned())
    })
    .await;
    sync.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repull_starts_again_from_cursor_zero() {
    let server = TestServer::start().await;
    let ada = Member::new(&server, "ada").await;
    let vault = ada.create_vault().await;
    let mac = ada.session(&server);
    let a = FakeEngine::default();
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();

    let observer = Arc::new(Observer::default());
    let engine = Arc::new(FakeEngine::default());
    let sync = ServerSync::start(&Handle::current(), mac.clone(), observer, quick());
    sync.add_vault(vault, engine.clone());
    eventually("r1 arrived", || engine.applied() == ["r1"]).await;
    let saves = engine.inner.lock().unwrap().saved.len();

    sync.repull(vault);
    eventually("pulled again", || engine.applied() == ["r1", "r1"]).await;
    let after = cursors(&engine).split_off(saves);
    assert_eq!(after[0], 0, "the cursor was reset first: {after:?}");
    // A vault that isn't added is ignored.
    sync.repull(Uuid::new_v4());
    sync.stop();
}

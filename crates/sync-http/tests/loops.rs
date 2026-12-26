//! Pull and push against an in-process server, with two simulated devices.

mod common;

use common::{create_vault, session, FakeEngine};
use halo_server::testing::TestServer;
use halo_sync_http::{pull, push, ServerState, SyncError};

#[tokio::test]
async fn records_sync_both_ways_and_the_cursor_is_saved() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b) = (FakeEngine::default(), FakeEngine::default());

    a.edit("r1", b"one");
    a.edit("r2", b"two");
    let sent = push(&mac, vault, &a).await.unwrap();
    assert_eq!(sent.sent, 2);
    assert_eq!(a.pending_count(), 0);

    let got = pull(&phone, vault, &b).await.unwrap();
    assert_eq!(got.saved, 2);
    assert_eq!(b.envelope("r1").unwrap(), b"one");
    let state = ServerState::decode(b.inner.lock().unwrap().state.as_deref());
    assert_eq!(state.cursor, got.cursor);
    assert!(state.cursor >= 2);

    // The other way, with an edit based on the pulled version.
    b.edit("r1", b"one, edited");
    b.delete("r2");
    push(&phone, vault, &b).await.unwrap();
    assert_eq!(b.pending_count(), 0);
    let got = pull(&mac, vault, &a).await.unwrap();
    assert_eq!((got.saved, got.deleted), (1, 1));
    assert_eq!(a.envelope("r1").unwrap(), b"one, edited");
    assert_eq!(a.envelope("r2"), None);

    // Nothing new: the saved cursor means nothing is fetched again.
    let again = pull(&mac, vault, &a).await.unwrap();
    assert_eq!((again.saved, again.deleted), (0, 0));
}

#[tokio::test]
async fn a_stale_write_conflicts_and_is_merged_then_sent_again() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b) = (FakeEngine::default(), FakeEngine::default());
    a.edit("r1", b"base");
    push(&mac, vault, &a).await.unwrap();
    pull(&phone, vault, &b).await.unwrap();

    a.edit("r1", b"mac");
    push(&mac, vault, &a).await.unwrap();
    // The phone hasn't seen the Mac's write.
    b.edit("r1", b"phone");
    let report = push(&phone, vault, &b).await.unwrap();
    assert_eq!(report.conflicts, 1);
    assert_eq!(b.inner.lock().unwrap().conflicts, vec!["r1".to_owned()]);
    // Merged (the fake keeps the local copy) and sent again on the new base.
    assert_eq!(b.pending_count(), 0);
    pull(&mac, vault, &a).await.unwrap();
    assert_eq!(a.envelope("r1").unwrap(), b"phone");
}

#[tokio::test]
async fn an_edit_to_a_record_deleted_elsewhere_follows_the_delete() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b) = (FakeEngine::default(), FakeEngine::default());
    a.edit("r1", b"base");
    push(&mac, vault, &a).await.unwrap();
    pull(&phone, vault, &b).await.unwrap();
    a.delete("r1");
    push(&mac, vault, &a).await.unwrap();
    b.edit("r1", b"late edit");
    let report = push(&phone, vault, &b).await.unwrap();
    assert_eq!(report.conflicts, 1);
    assert_eq!(b.envelope("r1"), None);
    assert_eq!(b.pending_count(), 0);
}

#[tokio::test]
async fn large_queues_go_in_batches_of_200() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b) = (FakeEngine::default(), FakeEngine::default());
    for n in 0..650 {
        a.edit(&format!("r{n:04}"), format!("v{n}").as_bytes());
    }
    let report = push(&mac, vault, &a).await.unwrap();
    // The server refuses more than 200 per push, so this took four batches.
    assert_eq!(report.sent, 650);
    // Two /changes pages (500 each at most), following `more`.
    let got = pull(&phone, vault, &b).await.unwrap();
    assert_eq!(got.saved, 650);
    assert_eq!(b.envelope("r0649").unwrap(), b"v649");
}

#[tokio::test]
async fn a_deleted_vault_is_gone_and_engine_failures_stop_the_loop() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let a = FakeEngine::default();
    a.edit("r1", b"x");
    a.inner.lock().unwrap().fail = true;
    assert!(matches!(
        push(&mac, vault, &a).await.unwrap_err(),
        SyncError::Engine(_)
    ));
    a.inner.lock().unwrap().fail = false;
    halo_server::admin::delete_vault(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
    )
    .await
    .unwrap();
    assert_eq!(
        pull(&mac, vault, &a).await.unwrap_err(),
        SyncError::VaultGone
    );
    assert_eq!(
        push(&mac, vault, &a).await.unwrap_err(),
        SyncError::VaultGone
    );
}

#[tokio::test]
async fn a_restored_server_gets_back_what_it_lost() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let (tablet, _) = session(&server, &ada, "iPad").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b, c) = (
        FakeEngine::default(),
        FakeEngine::default(),
        FakeEngine::default(),
    );
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();
    a.edit("r2", b"two");
    a.edit("r3", b"three");
    push(&mac, vault, &a).await.unwrap();
    let pulled = pull(&phone, vault, &b).await.unwrap();
    assert_eq!(pulled.cursor, 3);

    // The server is restored from a backup taken after r1: seq 2 and 3 are gone.
    server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute(
                "DELETE FROM records WHERE vault_id = ?1 AND seq > 1",
                [vault],
            )?;
            conn.execute(
                "UPDATE vault_seq SET next_seq = 2 WHERE vault_id = ?1",
                [vault],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // The phone's cursor (3) is ahead of the server: it starts over and sends
    // everything again.
    let again = pull(&phone, vault, &b).await.unwrap();
    assert!(again.restarted);
    assert_eq!(again.saved, 1);
    push(&phone, vault, &b).await.unwrap();
    assert_eq!(b.pending_count(), 0);

    // A new device gets every record.
    let got = pull(&tablet, vault, &c).await.unwrap();
    assert!(!got.restarted);
    assert_eq!(got.saved, 3);
    assert_eq!(c.envelope("r3").unwrap(), b"three");
}

/// Final review I2: after `halo-server restore` a device whose cursor is not
/// ahead of the new head (another device re-sent first) still starts over,
/// because the store epoch changed, and sends what only it had.
#[tokio::test]
async fn a_new_store_epoch_restarts_a_device_whose_cursor_looks_fine() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let (tablet, _) = session(&server, &ada, "iPad").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b, c) = (
        FakeEngine::default(),
        FakeEngine::default(),
        FakeEngine::default(),
    );
    a.edit("r1", b"one");
    push(&mac, vault, &a).await.unwrap();
    pull(&phone, vault, &b).await.unwrap();
    b.edit("p1", b"phone one");
    b.edit("p2", b"phone two");
    push(&phone, vault, &b).await.unwrap();
    assert_eq!(pull(&phone, vault, &b).await.unwrap().cursor, 3);
    a.edit("m1", b"only on the mac");
    push(&mac, vault, &a).await.unwrap();
    let pulled = pull(&mac, vault, &a).await.unwrap();
    assert_eq!(pulled.cursor, 4);
    let saved = ServerState::decode(a.inner.lock().unwrap().state.as_deref());
    let first_epoch = saved.epoch.clone().expect("the first epoch is saved");

    // Restored from a backup taken after r1, with a new epoch.
    let new_epoch = server
        .state
        .db()
        .run(move |conn| -> Result<String, halo_server::StoreError> {
            conn.execute(
                "DELETE FROM records WHERE vault_id = ?1 AND seq > 1",
                [vault],
            )?;
            conn.execute(
                "UPDATE vault_seq SET next_seq = 2 WHERE vault_id = ?1",
                [vault],
            )?;
            halo_server::store::new_store_epoch(conn)
        })
        .await
        .unwrap();
    assert_ne!(new_epoch, first_epoch);

    // The phone (cursor 3 > head 1) starts over and sends r1, p1, p2 again:
    // the head is back at 4, the Mac's cursor.
    assert!(pull(&phone, vault, &b).await.unwrap().restarted);
    push(&phone, vault, &b).await.unwrap();
    // The Mac's cursor isn't ahead, but the epoch changed: it starts over too
    // and sends m1, which only it had.
    let again = pull(&mac, vault, &a).await.unwrap();
    assert!(again.restarted);
    let saved = ServerState::decode(a.inner.lock().unwrap().state.as_deref());
    assert_eq!(saved.epoch.as_deref(), Some(new_epoch.as_str()));
    push(&mac, vault, &a).await.unwrap();
    assert_eq!(a.pending_count(), 0);
    // Nothing changes on the next pull.
    assert!(!pull(&mac, vault, &a).await.unwrap().restarted);

    let got = pull(&tablet, vault, &c).await.unwrap();
    assert_eq!(got.saved, 4);
    assert_eq!(c.envelope("m1").unwrap(), b"only on the mac");
}

/// The first scan consumes only hidden records. Script the second cursor
/// so the same fixture can also exercise malformed continuations.
async fn filtered_pages(next_cursor: u64, more: bool) -> halo_sync_http::ApiClient {
    use halo_server_api::{API_VERSION, API_VERSION_HEADER};
    use halo_sync_http::{ApiClient, ServerUrl};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let hidden = serde_json::json!({
            "records": [], "next_cursor": 4, "more": true, "head": 6
        });
        let visible = serde_json::json!({
            "records": [{"id":"host", "rtype":"node", "schema":1, "seq":5,
                         "envelope":"b25l", "deleted":false, "key_id":1}],
            "next_cursor": next_cursor, "more": more, "head": 6
        });
        for (cursor, body) in [(0, hidden), (4, visible)] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            let request = lines.next_line().await.unwrap().unwrap();
            assert!(request.contains(&format!("/changes?cursor={cursor}&")));
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
            }
            let body = body.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\n{API_VERSION_HEADER}: {API_VERSION}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    ApiClient::new(ServerUrl::parse(&url).unwrap())
}

#[tokio::test]
async fn pull_follows_empty_pages_and_rejects_bad_continuations_before_applying_them() {
    use halo_sync_http::{ClientError, Session};
    use std::sync::Arc;

    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = common::sign_in(&server, &ada, "Mac").await;
    let vault = uuid::Uuid::new_v4();
    for (next, more) in [(6, false), (4, true), (3, true)] {
        let api = filtered_pages(next, more).await;
        let session = Session::signed_in(api, &resp, Arc::new(common::Sink::default()));
        let engine = FakeEngine::default();
        let result = pull(&session, vault, &engine).await;
        let state = ServerState::decode(engine.inner.lock().unwrap().state.as_deref());
        if more {
            assert!(matches!(
                result,
                Err(SyncError::Client(ClientError::Protocol(_)))
            ));
            assert!(engine.applied().is_empty());
            assert_eq!(state.cursor, 4);
        } else {
            let report = result.unwrap();
            assert_eq!((report.saved, report.cursor, state.cursor), (1, 6, 6));
            assert_eq!(engine.envelope("host").unwrap(), b"one");
        }
    }
}

// Credential verification reads changes directly, bypassing pull and its engine.
#[tokio::test]
async fn changes_rejects_incomplete_scans_for_direct_callers() {
    let vault = uuid::Uuid::new_v4();
    for next in [4, 3] {
        let api = filtered_pages(next, true).await;
        let first = api.changes("token", vault, 0, 500).await.unwrap();
        assert!(first.more && first.records.is_empty());
        assert!(matches!(
            api.changes("token", vault, first.next_cursor, 500).await,
            Err(halo_sync_http::ClientError::Protocol(_))
        ));
    }
}

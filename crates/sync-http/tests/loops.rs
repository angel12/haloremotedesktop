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
    let vault = create_vault(&server, &resp.access).await;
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
    let vault = create_vault(&server, &resp.access).await;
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
    let vault = create_vault(&server, &resp.access).await;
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
    let vault = create_vault(&server, &resp.access).await;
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
    let vault = create_vault(&server, &resp.access).await;
    let a = FakeEngine::default();
    a.edit("r1", b"x");
    a.inner.lock().unwrap().fail = true;
    assert!(matches!(
        push(&mac, vault, &a).await.unwrap_err(),
        SyncError::Engine(_)
    ));
    a.inner.lock().unwrap().fail = false;
    halo_server::admin::delete_vault(&server.state, vault)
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
    let vault = create_vault(&server, &resp.access).await;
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

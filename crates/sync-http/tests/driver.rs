//! The per-server driver: pokes, debounced pushes, the polling fallback,
//! reconnects and the stop states, against an in-process server.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use common::{
    create_vault, eventually, quick, session, sign_in, FakeEngine, Observer, Proxy, Sink,
};
use halo_server::testing::TestServer;
use halo_sync_http::{ApiClient, Engine, ServerSync, ServerUrl, Session, SyncState};
use tokio::runtime::Handle;

fn start(session: Arc<Session>, observer: &Arc<Observer>) -> ServerSync {
    ServerSync::start(&Handle::current(), session, observer.clone(), quick())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pokes_pull_and_local_edits_push_after_a_quiet_period() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let (phone, _) = session(&server, &ada, "iPhone").await;
    let vault = create_vault(&server, &resp).await;
    let (a, b) = (
        Arc::new(FakeEngine::default()),
        Arc::new(FakeEngine::default()),
    );
    let (oa, ob) = (Arc::new(Observer::default()), Arc::new(Observer::default()));
    let sa = start(mac, &oa);
    let sb = start(phone, &ob);
    sa.add_vault(vault, a.clone());
    sb.add_vault(vault, b.clone());
    eventually("both streams ready", || {
        sa.state() == SyncState::Synced && sb.state() == SyncState::Synced
    })
    .await;

    for n in 0..5 {
        a.edit("r1", format!("draft {n}").as_bytes());
        sa.local_change(vault);
    }
    // One push after the edits settle; the poke makes the phone pull.
    eventually("the phone has the last draft", || {
        b.envelope("r1").as_deref() == Some(&b"draft 4"[..])
    })
    .await;
    // The phone can see the push before the Mac has recorded it as done.
    eventually("the Mac has nothing left to push", || {
        a.pending_count() == 0 && sa.vault_state(vault) == Some(SyncState::Synced)
    })
    .await;

    b.edit("r2", b"from the phone");
    sb.local_change(vault);
    eventually("the Mac has the phone's edit", || {
        a.envelope("r2").is_some()
    })
    .await;
    let vault_states = oa.vaults.lock().unwrap().clone();
    assert!(vault_states.contains(&(vault, SyncState::Syncing)));
    sa.stop();
    sb.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_stream_falls_back_to_polling_then_reconnects() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let proxy = Proxy::start(server.addr).await;
    let resp = sign_in(&server, &ada, "iPhone").await;
    let via_proxy = ApiClient::new(ServerUrl::parse(&proxy.url).unwrap());
    let phone = Arc::new(Session::signed_in(
        via_proxy,
        &resp,
        Arc::new(Sink::default()),
    ));
    let (mac, mac_resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &mac_resp).await;
    let (a, b) = (
        Arc::new(FakeEngine::default()),
        Arc::new(FakeEngine::default()),
    );
    let ob = Arc::new(Observer::default());
    let sb = start(phone, &ob);
    sb.add_vault(vault, b.clone());
    eventually("stream ready", || sb.state() == SyncState::Synced).await;
    eventually("told it is ready", || ob.ready.load(Ordering::SeqCst) == 1).await;

    proxy.cut_streams();
    eventually("offline", || {
        matches!(sb.state(), SyncState::Offline { .. })
    })
    .await;
    assert_eq!(
        sb.state(),
        SyncState::Offline {
            host: "127.0.0.1".into()
        }
    );
    // No stream, so no poke: the 300 ms poll still brings the change.
    a.edit("r1", b"while the stream is down");
    halo_sync_http::push(&mac, vault, a.as_ref()).await.unwrap();
    eventually("polled", || b.envelope("r1").is_some()).await;

    proxy.allow_streams();
    eventually("reconnected", || sb.state() == SyncState::Synced).await;
    // Events sent while it was down are lost: the observer hears it is
    // ready again, to catch up.
    eventually("told it is ready again", || {
        ob.ready.load(Ordering::SeqCst) == 2
    })
    .await;
    a.edit("r2", b"after");
    halo_sync_http::push(&mac, vault, a.as_ref()).await.unwrap();
    eventually("poked again", || b.envelope("r2").is_some()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_device_stops_with_signed_out() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let a = Arc::new(FakeEngine::default());
    let oa = Arc::new(Observer::default());
    let sa = start(mac.clone(), &oa);
    sa.add_vault(vault, a.clone());
    eventually("ready", || sa.state() == SyncState::Synced).await;
    halo_server::admin::revoke_device(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        resp.device_id,
    )
    .await
    .unwrap();
    eventually("signed out", || sa.state() == SyncState::SignedOut).await;
    assert_eq!(sa.halted(), Some(SyncState::SignedOut));
    assert!(mac.is_signed_out().await);
    // Edits stay queued.
    a.edit("r1", b"kept");
    sa.local_change(vault);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(a.pending_count(), 1);
    assert_eq!(sa.vault_state(vault), Some(SyncState::SignedOut));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_device_is_signed_out_at_its_next_refresh() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada, "Mac").await;
    let mac = Arc::new(Session::resume(
        common::client(&server),
        resp.refresh.clone(),
        Arc::new(Sink::default()),
    ));
    let vault = create_vault(&server, &resp).await;
    server.clock.advance(31 * 86_400);
    let oa = Arc::new(Observer::default());
    let sa = start(mac, &oa);
    sa.add_vault(vault, Arc::new(FakeEngine::default()));
    eventually("signed out", || sa.state() == SyncState::SignedOut).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_vault_is_reported_gone_once() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let oa = Arc::new(Observer::default());
    let sa = start(mac, &oa);
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::default());
    sa.add_vault(vault, engine);
    eventually("ready", || sa.state() == SyncState::Synced).await;
    halo_server::admin::delete_vault(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        vault,
    )
    .await
    .unwrap();
    eventually("gone", || !oa.gone.lock().unwrap().is_empty()).await;
    sa.sync_now(Some(vault));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(oa.gone.lock().unwrap().clone(), vec![vault]);
    assert_eq!(sa.vault_state(vault), None);
    assert!(sa.vaults().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_server_pauses_with_update_required() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 5.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            });
        }
    });
    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap());
    let session = Arc::new(Session::resume(api, "r".into(), Arc::new(Sink::default())));
    let o = Arc::new(Observer::default());
    let s = start(session, &o);
    eventually("paused", || {
        matches!(s.state(), SyncState::UpdateRequired { .. })
    })
    .await;
    assert!(matches!(
        s.halted(),
        Some(SyncState::UpdateRequired { server }) if server.major == 5
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_stream_is_dropped_and_reopened() {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::AtomicUsize;
    use tokio_tungstenite::tungstenite::Message;
    // A stream endpoint that accepts the token, says ready, then goes silent.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let opened = Arc::new(AtomicUsize::new(0));
    let count = opened.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
                    return;
                };
                let _ = ws.next().await;
                let _ = ws.send(Message::text(r#"{"ready":true}"#)).await;
                // Never reads again, so not even pings are answered; never sends.
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                drop(ws);
            });
        }
    });
    let api = ApiClient::new(ServerUrl::parse(&format!("http://{addr}")).unwrap());
    let resp = halo_server_api::SignInResponse {
        keys_reset: false,
        recovery_admin: false,
        recovery_request: None,
        device_id: uuid::Uuid::new_v4(),
        user_id: uuid::Uuid::new_v4(),
        refresh: "r".into(),
        access: "a".into(),
        expires_at: 0,
        settings: halo_server_api::SessionSettings {
            access_ttl_secs: 3600,
            idle_limit_days: None,
            passphrase_every_days: None,
        },
        has_keypair: true,
        source: halo_server_api::AccountSource::Local,
    };
    let session = Arc::new(Session::signed_in(api, &resp, Arc::new(Sink::default())));
    let o = Arc::new(Observer::default());
    let timing = halo_sync_http::Timing {
        stream_idle: std::time::Duration::from_millis(300),
        ..quick()
    };
    let s = ServerSync::start(&Handle::current(), session, o.clone(), timing);
    eventually("reconnected after silence", || {
        opened.load(Ordering::SeqCst) >= 3
    })
    .await;
    let states = o.server.lock().unwrap().clone();
    assert!(states.contains(&SyncState::Synced));
    assert!(states
        .iter()
        .any(|s| matches!(s, SyncState::Offline { .. })));
    s.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_sync_is_retried_without_a_poke() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let a = Arc::new(FakeEngine::default());
    let oa = Arc::new(Observer::default());
    let sa = start(mac, &oa);
    sa.add_vault(vault, a.clone());
    eventually("ready", || sa.state() == SyncState::Synced).await;
    a.inner.lock().unwrap().fail = true;
    a.edit("r1", b"x");
    sa.local_change(vault);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(a.pending_count(), 1);
    // The engine recovers; nothing pokes the worker, its retry sends it.
    a.inner.lock().unwrap().fail = false;
    eventually("retried", || a.pending_count() == 0).await;
}

#[tokio::test]
async fn a_repull_interrupts_continuous_edits() {
    use std::time::Duration;

    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let (mac, resp) = session(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let engine = Arc::new(FakeEngine::default());
    let mut timing = quick();
    timing.push_quiet = Duration::from_secs(30);
    let sync = ServerSync::start(
        &Handle::current(),
        mac,
        Arc::new(Observer::default()),
        timing,
    );
    eventually("stream ready", || sync.state() == SyncState::Synced).await;
    sync.add_vault(vault, engine.clone());
    eventually("initial pull complete", || {
        sync.vault_state(vault) == Some(SyncState::Synced)
    })
    .await;
    engine.inner.lock().unwrap().saved.clear();
    engine.edit("draft", b"first");
    sync.local_change(vault);
    tokio::task::yield_now().await;
    assert!(sync.repull(vault));
    eventually("cursor reset while edits continue", || {
        engine.edit("draft", b"editing");
        sync.local_change(vault);
        !engine.inner.lock().unwrap().saved.is_empty()
    })
    .await;
}

struct BrokenSink(AtomicBool);
impl halo_sync_http::TokenSink for BrokenSink {
    fn save_refresh_token(&self, _: &str) -> Result<(), String> {
        if self.0.load(Ordering::SeqCst) {
            return Err("keychain unavailable".into());
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_save_retry_clears_the_error_without_reconnecting() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let resp = sign_in(&server, &ada, "Mac").await;
    let vault = create_vault(&server, &resp).await;
    let sink = Arc::new(BrokenSink(AtomicBool::new(true)));
    let mac = Arc::new(Session::signed_in(
        common::client(&server),
        &resp,
        sink.clone(),
    ));
    let oa = Arc::new(Observer::default());
    let sa = start(mac.clone(), &oa);
    eventually("stream ready", || sa.state() == SyncState::Synced).await;
    assert!(matches!(
        mac.refresh_after(&resp.access).await,
        Err(halo_sync_http::ClientError::Persist(_))
    ));
    sa.add_vault(vault, Arc::new(FakeEngine::default()));
    eventually("error shown", || {
        matches!(sa.vault_state(vault), Some(SyncState::Error { .. }))
            && matches!(sa.state(), SyncState::Error { .. })
    })
    .await;
    sink.0.store(false, Ordering::SeqCst);
    eventually("saved on worker retry", || {
        sa.vault_state(vault) == Some(SyncState::Synced)
            && sa.state() == SyncState::Synced
            && oa.last_server() == Some(SyncState::Synced)
    })
    .await;
    assert_eq!(oa.ready.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_a_pending_token_does_not_mark_a_disconnected_stream_synced() {
    let server = TestServer::start().await;
    let ada = server.add_user("ada", "password-1").await;
    let proxy = Proxy::start(server.addr).await;
    let resp = sign_in(&server, &ada, "Mac").await;
    let sink = Arc::new(BrokenSink(AtomicBool::new(true)));
    let mac = Arc::new(Session::signed_in(
        ApiClient::new(ServerUrl::parse(&proxy.url).unwrap()),
        &resp,
        sink.clone(),
    ));
    let observer = Arc::new(Observer::default());
    let sync = start(mac.clone(), &observer);
    eventually("stream ready", || sync.state() == SyncState::Synced).await;
    proxy.cut_streams();
    eventually("offline", || {
        matches!(sync.state(), SyncState::Offline { .. })
    })
    .await;
    assert!(matches!(
        mac.refresh_after(&resp.access).await,
        Err(halo_sync_http::ClientError::Persist(_))
    ));
    eventually("save failed", || {
        matches!(sync.state(), SyncState::Error { .. })
    })
    .await;
    sink.0.store(false, Ordering::SeqCst);
    mac.access().await.unwrap();
    eventually("still offline", || {
        matches!(sync.state(), SyncState::Offline { .. })
    })
    .await;
}

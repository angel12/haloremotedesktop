//! The API client and the console against the in-process Proxmox test server.

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_proxmox::model::{GuestRef, GuestState, Kind, PowerAction, TaskState};
use halo_proto_proxmox::tls;
use halo_proto_proxmox::ws::connect_console;
use halo_proto_proxmox::{Api, ApiToken, ProxmoxError};
use halo_proto_vnc::connect_stream;
use halo_proxmox_testserver::{
    Power, Script, Step, TestPveServer, CT_RUNNING, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
    VIEWER_SECRET, VM_RUNNING, VM_STOPPED, VM_TEMPLATE,
};
use halo_vnc_testserver::pattern;

fn guest(vmid: u32, kind: Kind) -> GuestRef {
    GuestRef {
        node: "pve1".into(),
        vmid,
        kind,
    }
}

fn vm(vmid: u32) -> GuestRef {
    guest(vmid, Kind::Qemu)
}

fn api_with(server: &TestPveServer, id: &str, secret: &str) -> Api {
    Api::new(
        "127.0.0.1",
        server.port(),
        ApiToken::new(id, secret),
        server.certificate_fingerprint(),
    )
    .with_poll_interval(Duration::from_millis(20))
}

fn api(server: &TestPveServer) -> Api {
    api_with(server, TOKEN_ID, TOKEN_SECRET)
}

#[tokio::test]
async fn open_reports_the_certificate_and_checks_the_expected_one() {
    let server = TestPveServer::start(Script::default()).await;
    let timeout = Duration::from_secs(5);
    let (_tls, info) = tls::open("127.0.0.1", server.port(), timeout, None)
        .await
        .unwrap();
    assert_eq!(info.sha256, server.certificate_fingerprint());
    assert!(info.name_matches);
    // The handshake never asks the OS.
    assert!(!info.trusted_by_system);
    let again = tls::open(
        "127.0.0.1",
        server.port(),
        timeout,
        Some(&server.certificate_fingerprint()),
    )
    .await;
    assert!(again.is_ok());
    let wrong = tls::open("127.0.0.1", server.port(), timeout, Some("AA:BB")).await;
    assert_eq!(wrong.err(), Some(ProxmoxError::CertChanged));
}

#[tokio::test]
async fn a_self_signed_certificate_is_not_trusted_by_the_system() {
    let server = TestPveServer::start(Script::default()).await;
    let (_tls, _info, presented) =
        tls::open_presented("127.0.0.1", server.port(), Duration::from_secs(5), None)
            .await
            .unwrap();
    assert!(!tls::check_system_trust(&presented, "127.0.0.1").await);
}

#[tokio::test]
async fn nothing_listening_is_refused() {
    let server = TestPveServer::start(Script::default()).await;
    let port = server.port();
    drop(server);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let err = tls::open("127.0.0.1", port, Duration::from_secs(5), None)
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::Refused));
}

#[tokio::test]
async fn status_reports_a_running_vm_and_a_stopped_one() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let status = api.guest_status(&vm(VM_RUNNING)).await.unwrap();
    assert_eq!(status.state, GuestState::Running);
    assert_eq!(status.name.as_deref(), Some("web-01"));
    assert!(status.uptime_secs >= 86_412);
    let status = api.guest_status(&vm(VM_STOPPED)).await.unwrap();
    assert_eq!(status.state, GuestState::Stopped);
    let status = api
        .guest_status(&guest(CT_RUNNING, Kind::Lxc))
        .await
        .unwrap();
    assert_eq!(status.name.as_deref(), Some("dns"));
}

#[tokio::test]
async fn a_paused_vm_is_paused() {
    let server = TestPveServer::start(Script::default()).await;
    server.set_power(VM_RUNNING, Power::Paused);
    let status = api(&server).guest_status(&vm(VM_RUNNING)).await.unwrap();
    assert_eq!(status.state, GuestState::Paused);
}

#[tokio::test]
async fn every_request_carries_the_token_and_the_log_has_no_secret() {
    let server = TestPveServer::start(Script::default()).await;
    api(&server).guest_status(&vm(VM_RUNNING)).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].token_id.as_deref(), Some(TOKEN_ID));
    assert!(!server.log().report().contains(TOKEN_SECRET));
}

#[tokio::test]
async fn a_bad_token_is_unauthorized() {
    let server = TestPveServer::start(Script::default()).await;
    let err = api_with(&server, TOKEN_ID, "wrong")
        .guest_status(&vm(VM_RUNNING))
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::Unauthorized));
    let err = api_with(&server, "nobody@pve!x", "wrong")
        .guest_status(&vm(VM_RUNNING))
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::Unauthorized));
}

#[tokio::test]
async fn a_token_without_power_rights_is_forbidden_to_power() {
    let server = TestPveServer::start(Script::default()).await;
    let viewer = api_with(&server, VIEWER_ID, VIEWER_SECRET);
    match viewer.power(&vm(VM_STOPPED), PowerAction::Start).await {
        Err(ProxmoxError::Forbidden(message)) => {
            assert!(message.contains("Permission check failed"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    // It can still look and open a console.
    assert!(viewer.guest_status(&vm(VM_RUNNING)).await.is_ok());
    assert!(viewer.vncproxy(&vm(VM_RUNNING), None).await.is_ok());
}

#[tokio::test]
async fn a_missing_guest_is_no_such_guest() {
    let server = TestPveServer::start(Script::default()).await;
    // Real Proxmox answers 500 "... does not exist".
    let err = api(&server).guest_status(&vm(999)).await.err();
    assert_eq!(err, Some(ProxmoxError::NoSuchGuest));
    let err = api(&server)
        .guest_status(&guest(VM_RUNNING, Kind::Lxc))
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::NoSuchGuest));
}

#[tokio::test]
async fn a_scripted_failure_is_a_server_error_with_proxmoxs_words() {
    let server = TestPveServer::start(Script {
        fail: vec![(Step::Status, 500)],
        ..Script::default()
    })
    .await;
    let err = api(&server).guest_status(&vm(VM_RUNNING)).await.err();
    assert_eq!(err, Some(ProxmoxError::Server("scripted failure".into())));
}

#[tokio::test]
async fn start_returns_a_task_that_finishes() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let upid = api
        .power(&vm(VM_STOPPED), PowerAction::Start)
        .await
        .unwrap();
    assert!(upid.starts_with("UPID:pve1:"), "{upid}");
    let state = api
        .wait_task("pve1", &upid, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(
        state,
        TaskState::Stopped {
            ok: true,
            exit_status: "OK".into()
        }
    );
    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
    let status = api.guest_status(&vm(VM_STOPPED)).await.unwrap();
    assert_eq!(status.state, GuestState::Running);
}

#[tokio::test]
async fn a_slow_start_is_waited_for() {
    let server = TestPveServer::start(Script {
        start_delay: Duration::from_millis(300),
        ..Script::default()
    })
    .await;
    let api = api(&server);
    let upid = api
        .power(&vm(VM_STOPPED), PowerAction::Start)
        .await
        .unwrap();
    assert_eq!(
        api.task_status("pve1", &upid).await.unwrap(),
        TaskState::Running
    );
    let state = api
        .wait_task("pve1", &upid, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(matches!(state, TaskState::Stopped { ok: true, .. }));
    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
}

#[tokio::test]
async fn a_task_that_never_finishes_times_out() {
    let server = TestPveServer::start(Script {
        ignore_shutdown: true,
        ..Script::default()
    })
    .await;
    let api = api(&server);
    let upid = api
        .power(&vm(VM_RUNNING), PowerAction::Shutdown)
        .await
        .unwrap();
    let err = api
        .wait_task("pve1", &upid, Duration::from_millis(200))
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::Timeout));
}

#[tokio::test]
async fn a_failed_task_is_reported_not_raised() {
    let server = TestPveServer::start(Script {
        task_exit_status: Some("command 'qm start 101' failed".into()),
        ..Script::default()
    })
    .await;
    let api = api(&server);
    let upid = api
        .power(&vm(VM_STOPPED), PowerAction::Start)
        .await
        .unwrap();
    let state = api
        .wait_task("pve1", &upid, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(
        state,
        TaskState::Stopped {
            ok: false,
            exit_status: "command 'qm start 101' failed".into()
        }
    );
}

#[tokio::test]
async fn power_on_the_wrong_state_is_a_server_error() {
    let server = TestPveServer::start(Script::default()).await;
    let err = api(&server)
        .power(&vm(VM_RUNNING), PowerAction::Start)
        .await
        .err();
    assert_eq!(
        err,
        Some(ProxmoxError::Server("VM 100 already running".into()))
    );
}

#[tokio::test]
async fn reset_is_refused_for_a_container_without_asking_the_server() {
    let server = TestPveServer::start(Script::default()).await;
    let err = api(&server)
        .power(&guest(CT_RUNNING, Kind::Lxc), PowerAction::Reset)
        .await
        .err();
    assert!(matches!(err, Some(ProxmoxError::Protocol(_))), "{err:?}");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn the_guest_list_leaves_out_templates() {
    let server = TestPveServer::start(Script::default()).await;
    let list = api(&server).list_guests().await.unwrap();
    let ids: Vec<u32> = list.iter().map(|g| g.vmid).collect();
    assert!(ids.contains(&VM_RUNNING) && ids.contains(&VM_STOPPED) && ids.contains(&CT_RUNNING));
    assert!(!ids.contains(&VM_TEMPLATE));
    let ct = list.iter().find(|g| g.vmid == CT_RUNNING).unwrap();
    assert_eq!(ct.kind, Kind::Lxc);
    assert_eq!(ct.name.as_deref(), Some("dns"));
}

#[tokio::test]
async fn vncproxy_gives_a_ticket_and_password() {
    let server = TestPveServer::start(Script::default()).await;
    let proxy = api(&server).vncproxy(&vm(VM_RUNNING), None).await.unwrap();
    assert!((5900..=5999).contains(&proxy.port));
    assert_eq!(proxy.password.len(), 8);
    assert!(proxy.ticket.contains(":PVEVNC:"));
    assert_eq!(
        server.requests()[0].param("websocket"),
        Some("1"),
        "websocket=1 is sent"
    );
}

#[tokio::test]
async fn an_old_server_without_a_password_is_too_old() {
    let server = TestPveServer::start(Script {
        omit_password: true,
        ..Script::default()
    })
    .await;
    let err = api(&server).vncproxy(&vm(VM_RUNNING), None).await.err();
    assert_eq!(err, Some(ProxmoxError::TooOld));
}

#[tokio::test]
async fn a_container_gets_its_size_and_a_vm_does_not() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    // A VM would be refused (400) if the size were sent.
    api.vncproxy(&vm(VM_RUNNING), Some((1280, 720)))
        .await
        .unwrap();
    api.vncproxy(&guest(CT_RUNNING, Kind::Lxc), Some((1280, 720)))
        .await
        .unwrap();
    api.vncproxy(&guest(CT_RUNNING, Kind::Lxc), None)
        .await
        .unwrap();
    let proxies: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("vncproxy"))
        .collect();
    assert_eq!(proxies.len(), 3);
    assert_eq!(proxies[0].param("width"), None);
    assert_eq!(proxies[0].param("height"), None);
    assert_eq!(proxies[1].param("width"), Some("1280"));
    assert_eq!(proxies[1].param("height"), Some("720"));
    assert_eq!(proxies[2].param("width"), None);
}

#[tokio::test]
async fn a_container_size_is_clamped() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let ct = guest(CT_RUNNING, Kind::Lxc);
    api.vncproxy(&ct, Some((1, 99_999))).await.unwrap();
    api.vncproxy(&ct, Some((99_999, 1))).await.unwrap();
    let proxies: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("vncproxy"))
        .collect();
    assert_eq!(proxies[0].param("width"), Some("16"));
    assert_eq!(proxies[0].param("height"), Some("2160"));
    assert_eq!(proxies[1].param("width"), Some("4096"));
    assert_eq!(proxies[1].param("height"), Some("16"));
}

#[tokio::test]
async fn vncproxy_on_a_stopped_guest_is_a_server_error() {
    let server = TestPveServer::start(Script::default()).await;
    let err = api(&server).vncproxy(&vm(VM_STOPPED), None).await.err();
    assert_eq!(err, Some(ProxmoxError::Server("VM 101 not running".into())));
}

#[tokio::test]
async fn a_changed_certificate_stops_every_call() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    api.guest_status(&vm(VM_RUNNING)).await.unwrap();
    server.rotate_cert();
    assert_eq!(
        api.guest_status(&vm(VM_RUNNING)).await.err(),
        Some(ProxmoxError::CertChanged)
    );
    // Nothing was sent to the impostor.
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn the_console_carries_a_vnc_session() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    let ws = connect_console(&api, &target, &proxy).await.unwrap();

    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
    assert!(hs.offered().contains(&2), "{:?}", hs.offered());
    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
    assert_eq!((authed.width, authed.height), (1024, 768));
    assert_eq!(authed.name, "web-01");

    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = authed.start(fb.clone());
    let want = pattern(1024, 768);
    for _ in 0..500 {
        let shown = fb.size() == (1024, 768)
            && fb.write(|p| {
                [(10u32, 20u32), (700, 300)].iter().all(|&(x, y)| {
                    let i = (y as usize * 1024 + x as usize) * 4;
                    p.pixel(x, y)[..3] == want[i..i + 3]
                })
            });
        if shown {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the first frame never arrived");
}

#[tokio::test]
async fn the_container_console_has_the_asked_size() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = guest(CT_RUNNING, Kind::Lxc);
    let proxy = api.vncproxy(&target, Some((800, 600))).await.unwrap();
    let ws = connect_console(&api, &target, &proxy).await.unwrap();
    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
    assert_eq!((authed.width, authed.height), (800, 600));
}

#[tokio::test]
async fn a_wrong_vnc_password_is_refused_over_the_console() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    let ws = connect_console(&api, &target, &proxy).await.unwrap();
    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
    assert!(hs.auth_vnc("nope1234").await.is_err());
}

#[tokio::test]
async fn a_ticket_works_once() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    connect_console(&api, &target, &proxy).await.unwrap();
    let again = connect_console(&api, &target, &proxy).await.err();
    assert_eq!(again, Some(ProxmoxError::Unauthorized));
}

#[tokio::test]
async fn the_console_needs_a_valid_token() {
    let server = TestPveServer::start(Script::default()).await;
    let target = vm(VM_RUNNING);
    let proxy = api(&server).vncproxy(&target, None).await.unwrap();
    let err = connect_console(&api_with(&server, TOKEN_ID, "wrong"), &target, &proxy)
        .await
        .err();
    assert_eq!(err, Some(ProxmoxError::Unauthorized));
}

#[tokio::test]
async fn the_console_refuses_a_changed_certificate() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    server.rotate_cert();
    let err = connect_console(&api, &target, &proxy).await.err();
    assert_eq!(err, Some(ProxmoxError::CertChanged));
}

#[tokio::test]
async fn a_failed_upgrade_is_a_server_error() {
    let server = TestPveServer::start(Script {
        fail: vec![(Step::VncWebSocket, 500)],
        ..Script::default()
    })
    .await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    let err = connect_console(&api, &target, &proxy).await.err();
    assert_eq!(err, Some(ProxmoxError::Server("scripted failure".into())));
}

#[tokio::test]
async fn shutdown_ends_the_console_like_end_of_stream() {
    let server = TestPveServer::start(Script::default()).await;
    let api = api(&server);
    let target = vm(VM_RUNNING);
    let proxy = api.vncproxy(&target, None).await.unwrap();
    let ws = connect_console(&api, &target, &proxy).await.unwrap();
    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = authed.start(fb);
    let upid = api.power(&target, PowerAction::Shutdown).await.unwrap();
    api.wait_task("pve1", &upid, Duration::from_secs(5))
        .await
        .unwrap();
    let lost = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let halo_proto_vnc::VncEvent::Lost(e) = reader.next().await {
                return e;
            }
        }
    })
    .await
    .expect("the console should end");
    assert_eq!(lost, halo_proto_vnc::VncError::Lost);
}

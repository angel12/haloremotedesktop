//! The Proxmox driver end to end against the in-process Proxmox test server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proxmox_testserver::{
    Power, Script, Step, TestPveServer, CT_RUNNING, NODE, NODE2, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
    VIEWER_SECRET, VM_RUNNING, VM_STOPPED,
};
use halo_session::{
    ApiToken, CertInfo, CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind,
    EnvError, GuestKind, GuestPower, GuestRef, PinnedCertInfo, PowerAction, PromptReason,
    ProxmoxDriver, ProxmoxEnvironment, ProxmoxGuestTarget, ProxmoxLimits, ProxmoxTarget,
    RemoteSize, SaveOffer, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize,
};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<ProxmoxTarget>,
    pins: Mutex<Vec<(u16, PinnedCertInfo)>>,
    saved: Mutex<Vec<(String, String)>>,
    /// Every `guest_moved` call.
    moves: Mutex<Vec<(GuestRef, GuestRef)>>,
    /// `guest_moved` fails (after recording the call) and changes nothing.
    refuse_moves: AtomicBool,
}

impl Env {
    fn new(target: ProxmoxTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(target),
            pins: Mutex::new(Vec::new()),
            saved: Mutex::new(Vec::new()),
            moves: Mutex::new(Vec::new()),
            refuse_moves: AtomicBool::new(false),
        })
    }

    fn pin(&self, port: u16, sha256: String) {
        self.pins.lock().unwrap().push((
            port,
            PinnedCertInfo {
                sha256,
                not_after_ms: i64::MAX,
            },
        ));
    }

    fn pinned(&self) -> Vec<String> {
        self.pins
            .lock()
            .unwrap()
            .iter()
            .map(|(_, p)| p.sha256.clone())
            .collect()
    }

    fn set_token(&self, token: Option<ApiToken>) {
        self.target.lock().unwrap().token = token;
    }
}

impl ProxmoxEnvironment for Env {
    fn resolve(&self) -> Result<ProxmoxTarget, EnvError> {
        Ok(self.target.lock().unwrap().clone())
    }

    fn pinned_cert(&self, _host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError> {
        Ok(self
            .pins
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == port)
            .map(|(_, c)| c.clone()))
    }

    fn pin_cert(&self, _host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError> {
        let mut pins = self.pins.lock().unwrap();
        pins.retain(|(p, _)| *p != port);
        pins.push((
            port,
            PinnedCertInfo {
                sha256: cert.sha256.clone(),
                not_after_ms: cert.not_after_ms,
            },
        ));
        Ok(())
    }

    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError> {
        self.saved
            .lock()
            .unwrap()
            .push((typed.id.clone(), typed.secret.to_string()));
        Ok(())
    }

    fn guest_moved(&self, from: &GuestRef, to: &GuestRef) -> Result<(), EnvError> {
        self.moves.lock().unwrap().push((from.clone(), to.clone()));
        if self.refuse_moves.load(Ordering::SeqCst) {
            return Err(EnvError::Other("the vault is locked".into()));
        }
        let mut target = self.target.lock().unwrap();
        if let Some(g) = target.guest.as_mut().filter(|g| g.guest == *from) {
            g.guest = to.clone();
        }
        Ok(())
    }
}

fn guest(vmid: u32, kind: GuestKind) -> Option<ProxmoxGuestTarget> {
    Some(ProxmoxGuestTarget {
        guest: GuestRef {
            node: NODE.into(),
            vmid,
            kind,
        },
        name: None,
    })
}

fn token(id: &str, secret: &str) -> Option<ApiToken> {
    Some(ApiToken::new(id, secret))
}

fn good_token() -> Option<ApiToken> {
    token(TOKEN_ID, TOKEN_SECRET)
}

fn target(port: u16, vmid: u32, kind: GuestKind, token: Option<ApiToken>) -> ProxmoxTarget {
    ProxmoxTarget {
        host: "127.0.0.1".into(),
        port,
        guest: guest(vmid, kind),
        token,
        view_only: false,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
    }
}

fn answer(id: &str, secret: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: id.into(),
        secret: Zeroizing::new(secret.into()),
        save,
    })
}

const OPEN: RemoteSize = RemoteSize {
    width: 800,
    height: 600,
    scale_percent: 100,
};

/// Short limits, so the waits that take minutes in the app take a moment here.
const QUICK: ProxmoxLimits = ProxmoxLimits {
    start: Duration::from_millis(400),
    shutdown: Duration::from_millis(400),
    other: Duration::from_millis(400),
    poll: Duration::from_millis(20),
    restart_grace: Duration::from_secs(30),
};

struct Open {
    h: SessionHandle,
    fb: Arc<Framebuffer>,
    _m: SessionManager,
}

fn open_with(env: &Arc<Env>, limits: ProxmoxLimits) -> Open {
    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
    let fb = Arc::new(Framebuffer::new(1, 1));
    let driver = ProxmoxDriver::new(env.clone(), fb.clone(), OPEN).with_limits(limits);
    let h = m.open(driver, TermSize::DEFAULT);
    Open { h, fb, _m: m }
}

fn open(env: &Arc<Env>) -> Open {
    open_with(env, QUICK)
}

/// A server, and an environment that already trusts its certificate.
async fn trusted(
    script: Script,
    vmid: u32,
    kind: GuestKind,
    token: Option<ApiToken>,
) -> (TestPveServer, Arc<Env>) {
    let server = TestPveServer::start(script).await;
    let env = Env::new(target(server.port(), vmid, kind, token));
    env.pin(server.port(), server.certificate_fingerprint());
    (server, env)
}

async fn next(h: &SessionHandle, what: &str) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(30), h.next_event())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Skips states and pointer shapes until something else arrives.
async fn next_interesting(h: &SessionHandle, what: &str) -> SessionEvent {
    loop {
        match next(h, what).await {
            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating)
            | SessionEvent::Cursor { .. } => continue,
            e => return e,
        }
    }
}

/// Like `next_interesting`, but also skips guest status reports.
async fn next_plain(h: &SessionHandle, what: &str) -> SessionEvent {
    loop {
        match next_interesting(h, what).await {
            SessionEvent::GuestStatus { .. } => continue,
            e => return e,
        }
    }
}

async fn connected_at(h: &SessionHandle, width: u32, height: u32) {
    assert_eq!(
        next_plain(h, "the connected state").await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_plain(h, "the desktop size").await,
        SessionEvent::DesktopResized { width, height }
    );
}

async fn connected(h: &SessionHandle) {
    connected_at(h, 1024, 768).await;
}

/// Waits, through reconnect attempts, for the session to close.
async fn closed(h: &SessionHandle) -> CloseReason {
    loop {
        match next_plain(h, "the close").await {
            SessionEvent::DesktopResized { .. }
            | SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
            SessionEvent::Closed(reason) => return reason,
            other => panic!("unexpected {other:?}"),
        }
    }
}

async fn notice(h: &SessionHandle) -> String {
    loop {
        match next_plain(h, "a notice").await {
            SessionEvent::Notice { message } => return message,
            SessionEvent::DesktopResized { .. } => continue,
            other => panic!("expected a notice, got {other:?}"),
        }
    }
}

async fn wait_for_state(h: &SessionHandle, want: SessionState) {
    loop {
        match next_interesting(h, "a state").await {
            SessionEvent::State(s) if s == want => return,
            SessionEvent::Closed(reason) => panic!("closed instead: {reason:?}"),
            _ => {}
        }
    }
}

/// The framebuffer follows the desktop on its own thread.
async fn fb_size(fb: &Framebuffer, want: (u32, u32)) {
    for _ in 0..500 {
        if fb.size() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the framebuffer stayed {:?}, not {want:?}", fb.size());
}

fn count(server: &TestPveServer, suffix: &str) -> usize {
    server
        .requests()
        .iter()
        .filter(|r| r.path.ends_with(suffix))
        .count()
}

#[tokio::test]
async fn the_certificate_and_token_are_asked_once_then_the_console_opens() {
    let server = TestPveServer::start(Script::default()).await;
    let env = Env::new(target(server.port(), VM_RUNNING, GuestKind::Qemu, None));
    let s = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id,
        kind,
        name_matches,
        trusted_by_system,
        sha256,
        ..
    } = next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    assert_eq!(kind, CertificateKind::New);
    assert!(name_matches && !trusted_by_system);
    assert_eq!(sha256, server.certificate_fingerprint());
    assert!(server.requests().is_empty(), "nothing is sent before trust");
    s.h.answer_trust(prompt_id, true);

    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        can_save,
        ..
    } = next_interesting(&s.h, "the token prompt").await
    else {
        panic!("expected the token prompt");
    };
    assert_eq!(kind, CredentialPromptKind::ApiToken { id_hint: None });
    assert_eq!(reason, PromptReason::Missing);
    assert!(can_save);
    s.h.answer_credential(prompt_id, answer(TOKEN_ID, TOKEN_SECRET, true));

    // The test server's uptime is 86,412 s plus the real time since it
    // started, so allow for a slow run instead of asking for the exact base.
    let SessionEvent::GuestStatus { state, uptime_secs } =
        next_interesting(&s.h, "the status").await
    else {
        panic!("expected the guest status");
    };
    assert_eq!(state, GuestPower::Running);
    assert!(
        (86_412..86_412 + 60).contains(&uptime_secs),
        "uptime {uptime_secs} s is not the server's 86,412 s plus a little elapsed time"
    );
    connected(&s.h).await;
    fb_size(&s.fb, (1024, 768)).await;
    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
    assert_eq!(
        *env.saved.lock().unwrap(),
        vec![(TOKEN_ID.to_owned(), TOKEN_SECRET.to_owned())]
    );
    // A VM's console is opened at the VM's own size: no size is sent.
    let proxy = server
        .requests()
        .into_iter()
        .find(|r| r.path.ends_with("vncproxy"))
        .expect("a vncproxy call");
    assert_eq!(proxy.param("width"), None);
    assert_eq!(proxy.token_id.as_deref(), Some(TOKEN_ID));

    // A second session finds the pin and the saved token: no prompts.
    env.set_token(good_token());
    let again = open(&env);
    connected(&again.h).await;
}

#[tokio::test]
async fn declining_the_certificate_closes_and_sends_nothing() {
    let server = TestPveServer::start(Script::default()).await;
    let env = Env::new(target(
        server.port(),
        VM_RUNNING,
        GuestKind::Qemu,
        good_token(),
    ));
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, false);
    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
    assert!(env.pinned().is_empty());
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_changed_certificate_warns_and_declining_keeps_the_pin() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let old = env.pinned()[0].clone();
    server.rotate_cert();
    let s = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id, kind, ..
    } = next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    let CertificateKind::Changed { old_sha256, .. } = kind else {
        panic!("expected Changed, got {kind:?}");
    };
    assert_eq!(old_sha256, old);
    s.h.answer_trust(prompt_id, false);
    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
    assert_eq!(env.pinned(), vec![old], "the old pin stays");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_changed_certificate_on_reconnect_fails_without_asking() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    server.rotate_cert();
    server.drop_connections();
    assert_eq!(closed(&s.h).await, CloseReason::HostKeyChanged);
    assert_eq!(
        count(&server, "vncproxy"),
        1,
        "no second console was asked for"
    );
}

#[tokio::test]
async fn a_wrong_token_asks_again_and_a_typed_one_is_remembered_for_reconnects() {
    let (server, env) = trusted(
        Script::default(),
        VM_RUNNING,
        GuestKind::Qemu,
        token(TOKEN_ID, "wrong"),
    )
    .await;
    let s = open(&env);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        ..
    } = next_interesting(&s.h, "the token prompt").await
    else {
        panic!("expected the token prompt");
    };
    assert_eq!(reason, PromptReason::Rejected);
    assert_eq!(
        kind,
        CredentialPromptKind::ApiToken {
            id_hint: Some(TOKEN_ID.into())
        }
    );
    // Asked again when the typed one is wrong too.
    s.h.answer_credential(prompt_id, answer(TOKEN_ID, "also wrong", false));
    let SessionEvent::CredentialPrompt {
        prompt_id, reason, ..
    } = next_interesting(&s.h, "the second token prompt").await
    else {
        panic!("expected the token prompt again");
    };
    assert_eq!(reason, PromptReason::Rejected);
    s.h.answer_credential(prompt_id, answer(TOKEN_ID, TOKEN_SECRET, false));
    connected(&s.h).await;
    assert!(
        env.saved.lock().unwrap().is_empty(),
        "not saved unless asked"
    );

    // The reconnect uses what was typed and never prompts.
    server.drop_connections();
    wait_for_state(&s.h, SessionState::Connected).await;
    assert_eq!(
        next_plain(&s.h, "the desktop size").await,
        SessionEvent::DesktopResized {
            width: 1024,
            height: 768
        }
    );
}

#[tokio::test]
async fn a_reconnect_with_a_rejected_token_never_prompts() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    // The saved token is revoked: the reconnect reads it afresh and closes.
    env.set_token(token(TOKEN_ID, "revoked"));
    server.drop_connections();
    assert_eq!(
        closed(&s.h).await,
        CloseReason::AuthFailed(Some("The API token was rejected.".into()))
    );
}

#[tokio::test]
async fn no_guest_chosen_says_so_before_anything_is_sent() {
    let server = TestPveServer::start(Script::default()).await;
    let mut t = target(server.port(), VM_RUNNING, GuestKind::Qemu, good_token());
    t.guest = None;
    let env = Env::new(t);
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Internal("Choose a guest in the inspector first.".into())
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_missing_guest_is_named() {
    let (_server, env) = trusted(Script::default(), 999, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Internal("No guest 999 on pve1.".into())
    );
}

#[tokio::test]
async fn a_token_without_console_rights_is_told_what_it_needs() {
    let script = Script {
        fail: vec![(Step::Status, 403)],
        ..Script::default()
    };
    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::AuthFailed(Some(
            "The token can't open this console (needs VM.Audit and VM.Console).".into()
        ))
    );
}

#[tokio::test]
async fn a_refused_console_upgrade_on_a_first_connect_says_so() {
    let script = Script {
        fail: vec![(Step::VncWebSocket, 401)],
        ..Script::default()
    };
    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::AuthFailed(Some("Proxmox refused the console for this token.".into()))
    );
}

#[tokio::test]
async fn an_old_server_without_a_console_password_is_unsupported() {
    let script = Script {
        omit_password: true,
        ..Script::default()
    };
    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Unsupported("This Proxmox VE is too old for Halo's console.".into())
    );
}

#[tokio::test]
async fn a_container_console_opens_at_the_view_size() {
    let (server, env) = trusted(Script::default(), CT_RUNNING, GuestKind::Lxc, good_token()).await;
    let s = open(&env);
    connected_at(&s.h, 800, 600).await;
    let proxy = server
        .requests()
        .into_iter()
        .find(|r| r.path.ends_with("vncproxy"))
        .expect("a vncproxy call");
    assert_eq!(proxy.param("width"), Some("800"));
    assert_eq!(proxy.param("height"), Some("600"));
}

#[tokio::test]
async fn a_stopped_guest_asks_to_start_then_connects() {
    let script = Script {
        start_delay: Duration::from_millis(100),
        ..Script::default()
    };
    let (server, env) = trusted(script, VM_STOPPED, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    assert_eq!(
        next_interesting(&s.h, "the stopped status").await,
        SessionEvent::GuestStatus {
            state: GuestPower::Stopped,
            uptime_secs: 0
        }
    );
    let SessionEvent::StartGuestPrompt { prompt_id, name } =
        next_interesting(&s.h, "the start prompt").await
    else {
        panic!("expected the start prompt");
    };
    assert_eq!(name, "db-01");
    assert_eq!(count(&server, "vncproxy"), 0, "no console while it is off");
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
}

#[tokio::test]
async fn cancelling_the_start_prompt_ends_the_session() {
    let (server, env) = trusted(Script::default(), VM_STOPPED, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
        next_plain(&s.h, "the start prompt").await
    else {
        panic!("expected the start prompt");
    };
    s.h.answer_trust(prompt_id, false);
    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
    assert_eq!(count(&server, "start"), 0);
}

#[tokio::test]
async fn a_guest_that_does_not_start_in_time_is_reported() {
    let script = Script {
        start_delay: Duration::from_secs(30),
        ..Script::default()
    };
    let (_server, env) = trusted(script, VM_STOPPED, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
        next_plain(&s.h, "the start prompt").await
    else {
        panic!("expected the start prompt");
    };
    s.h.answer_trust(prompt_id, true);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Internal("db-01 didn't start in time.".into())
    );
}

#[tokio::test]
async fn a_token_that_cannot_power_manage_says_so_when_starting() {
    let (_server, env) = trusted(
        Script::default(),
        VM_STOPPED,
        GuestKind::Qemu,
        token(VIEWER_ID, VIEWER_SECRET),
    )
    .await;
    let s = open(&env);
    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
        next_plain(&s.h, "the start prompt").await
    else {
        panic!("expected the start prompt");
    };
    s.h.answer_trust(prompt_id, true);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::AuthFailed(Some(
            "This token can't power-manage db-01 (needs VM.PowerMgmt)".into()
        ))
    );
}

#[tokio::test]
async fn a_reboot_redraws_on_the_same_console() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    assert!(matches!(
        next_interesting(&s.h, "the status after the reboot").await,
        SessionEvent::GuestStatus {
            state: GuestPower::Running,
            ..
        }
    ));
    assert_eq!(count(&server, "status/reboot"), 1);
    assert_eq!(count(&server, "vncproxy"), 1, "the console was kept");
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
}

#[tokio::test]
async fn a_containers_dropped_console_reconnects_after_a_reboot() {
    let script = Script {
        drop_ws_on_reboot: true,
        power_delay: Duration::from_millis(150),
        ..Script::default()
    };
    let (server, env) = trusted(script, CT_RUNNING, GuestKind::Lxc, good_token()).await;
    let s = open(&env);
    connected_at(&s.h, 800, 600).await;
    s.h.power(PowerAction::Reboot);
    // Reconnecting, never the off state, and then a new console.
    let mut reconnecting = false;
    loop {
        match next_interesting(&s.h, "the reconnect").await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => reconnecting = true,
            SessionEvent::State(SessionState::Connected) => break,
            SessionEvent::State(SessionState::GuestOff) => panic!("went off"),
            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    assert!(reconnecting);
    assert_eq!(count(&server, "vncproxy"), 2);
}

#[tokio::test]
async fn shut_down_turns_off_and_start_brings_it_back() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    s.h.power(PowerAction::Shutdown);
    assert_eq!(
        next_interesting(&s.h, "the stopped status").await,
        SessionEvent::GuestStatus {
            state: GuestPower::Stopped,
            uptime_secs: 0
        }
    );
    assert_eq!(
        next_interesting(&s.h, "the off state").await,
        SessionEvent::State(SessionState::GuestOff)
    );
    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
    // Off: no retries.
    let before = server.requests().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.requests().len(), before);

    s.h.power(PowerAction::Start);
    wait_for_state(&s.h, SessionState::Connected).await;
    assert_eq!(
        next_plain(&s.h, "the desktop size").await,
        SessionEvent::DesktopResized {
            width: 1024,
            height: 768
        }
    );
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
    // Started without asking again.
    assert_eq!(count(&server, "status/start"), 1);
}

#[tokio::test]
async fn a_guest_found_stopped_on_reconnect_goes_off_without_asking() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    // Stopped from outside (the host, another admin): the console is cut.
    server.set_power(VM_RUNNING, Power::Stopped);
    wait_for_state(&s.h, SessionState::GuestOff).await;
    s.h.close();
    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
}

#[tokio::test]
async fn a_shutdown_the_guest_ignores_sends_the_notice() {
    let script = Script {
        ignore_shutdown: true,
        ..Script::default()
    };
    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    // Real time with a short limit (the test server's replies are real I/O,
    // which paused time would race): the shutdown limit stands in for 2 minutes.
    let s = open_with(
        &env,
        ProxmoxLimits {
            shutdown: Duration::from_millis(300),
            ..QUICK
        },
    );
    connected(&s.h).await;
    s.h.power(PowerAction::Shutdown);
    assert_eq!(
        notice(&s.h).await,
        "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
    );
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
    // Still connected: a Stop right after works.
    server.update_script(|s| s.ignore_shutdown = false);
    s.h.power(PowerAction::Stop);
    wait_for_state(&s.h, SessionState::GuestOff).await;
}

#[tokio::test]
async fn reset_on_a_container_is_refused_without_a_call() {
    let (server, env) = trusted(Script::default(), CT_RUNNING, GuestKind::Lxc, good_token()).await;
    let s = open(&env);
    connected_at(&s.h, 800, 600).await;
    s.h.power(PowerAction::Reset);
    assert_eq!(
        notice(&s.h).await,
        "dns is a container, which has no Reset. Use Reboot or Stop."
    );
    assert_eq!(count(&server, "status/reset"), 0);
}

#[tokio::test]
async fn a_token_without_power_rights_gets_a_notice_and_keeps_the_console() {
    let (server, env) = trusted(
        Script::default(),
        VM_RUNNING,
        GuestKind::Qemu,
        token(VIEWER_ID, VIEWER_SECRET),
    )
    .await;
    let s = open(&env);
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    assert_eq!(
        notice(&s.h).await,
        "This token can't power-manage web-01 (needs VM.PowerMgmt)"
    );
    assert_eq!(count(&server, "vncproxy"), 1);
}

#[tokio::test]
async fn a_failed_power_task_says_why() {
    let script = Script {
        task_exit_status: Some("VM quit/powerdown failed".into()),
        ..Script::default()
    };
    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    s.h.power(PowerAction::Shutdown);
    assert_eq!(
        notice(&s.h).await,
        "Couldn't shut down web-01: VM quit/powerdown failed"
    );
}

#[test]
fn the_target_never_shows_the_secret() {
    let t = target(8006, VM_RUNNING, GuestKind::Qemu, good_token());
    assert!(!format!("{t:?}").contains(TOKEN_SECRET));
}

#[tokio::test]
async fn a_reconnect_in_the_gap_of_our_own_reboot_retries_instead_of_going_off() {
    let script = Script {
        reboot_stopped_gap: Duration::from_millis(1500),
        ..Script::default()
    };
    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    // The guest shows stopped for a while and its console is cut: the first
    // reconnect lands in the gap and must not give up.
    // Ordered proof that a reconnect landed in the gap: a reconnect attempt
    // (Reconnecting) saw the guest stopped, and then retried (Reconnecting
    // again) before it connected. The stop reported before the first
    // Reconnecting is the reboot's own result, so it doesn't count.
    let mut attempts = 0;
    let mut stopped_in_reconnect = false;
    let mut retried_after_stop = false;
    loop {
        match next_interesting(&s.h, "the reconnect").await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => {
                attempts += 1;
                if stopped_in_reconnect {
                    retried_after_stop = true;
                }
            }
            SessionEvent::GuestStatus {
                state: GuestPower::Stopped,
                ..
            } if attempts > 0 => stopped_in_reconnect = true,
            SessionEvent::State(SessionState::Connected) => break,
            SessionEvent::State(SessionState::GuestOff) => panic!("went off mid-reboot"),
            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    assert!(stopped_in_reconnect && retried_after_stop);
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
}

#[tokio::test]
async fn a_guest_stopped_from_outside_still_goes_off_even_after_an_old_reboot() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    // No reboot from this session: nothing explains the stop.
    let s = open(&env);
    connected(&s.h).await;
    server.set_power(VM_RUNNING, Power::Stopped);
    wait_for_state(&s.h, SessionState::GuestOff).await;

    // A reboot whose window has passed doesn't hide a later stop either.
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open_with(
        &env,
        ProxmoxLimits {
            restart_grace: Duration::from_millis(1),
            ..QUICK
        },
    );
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    assert!(matches!(
        next_interesting(&s.h, "the status after the reboot").await,
        SessionEvent::GuestStatus { .. }
    ));
    tokio::time::sleep(Duration::from_millis(20)).await;
    server.set_power(VM_RUNNING, Power::Stopped);
    wait_for_state(&s.h, SessionState::GuestOff).await;
}

#[tokio::test]
async fn a_shutdown_ends_the_restart_window() {
    // A slow reboot keeps its window open (its task is still running). Then a
    // shutdown the guest ignores is slow too, so the guest stays running and
    // the window must still be open until the shutdown ends it.
    let script = Script {
        power_delay: Duration::from_millis(500),
        ignore_shutdown: true,
        ..Script::default()
    };
    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    // A long grace, so a window that survives the shutdown keeps the session
    // retrying well past the point where this test has judged it.
    let s = open_with(
        &env,
        ProxmoxLimits {
            other: Duration::from_millis(150),
            restart_grace: Duration::from_secs(3),
            ..QUICK
        },
    );
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    assert_eq!(notice(&s.h).await, "web-01 is taking too long to reboot.");
    s.h.power(PowerAction::Shutdown);
    assert_eq!(
        notice(&s.h).await,
        "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
    );
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));

    // Stopped from outside, console cut. The shutdown ended the window, so the
    // reconnect finds the guest off and goes off at once: one retry at most.
    server.set_power(VM_RUNNING, Power::Stopped);
    let mut attempts = 0;
    loop {
        match next_interesting(&s.h, "the off state").await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => attempts += 1,
            SessionEvent::State(SessionState::GuestOff) => break,
            SessionEvent::State(SessionState::Connected) => panic!("connected to a stopped guest"),
            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    assert_eq!(attempts, 1, "retried a stop that no restart explains");
    // Off: no retries.
    let before = server.requests().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.requests().len(), before);
}

#[tokio::test]
async fn a_slow_reboot_keeps_the_restart_window() {
    // The reboot's task outlasts the `other` limit (the wait gives up, the
    // reboot is still under way), then the guest shows stopped and its console
    // is cut. The reconnect lands in the gap and must retry, not go off.
    let script = Script {
        power_delay: Duration::from_millis(500),
        reboot_stopped_gap: Duration::from_millis(1500),
        ..Script::default()
    };
    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open_with(
        &env,
        ProxmoxLimits {
            other: Duration::from_millis(150),
            ..QUICK
        },
    );
    connected(&s.h).await;
    s.h.power(PowerAction::Reboot);
    let mut noticed = false;
    // As in the gap test: a reconnect saw the guest stopped, then retried.
    let mut attempts = 0;
    let mut stopped_in_reconnect = false;
    let mut retried_after_stop = false;
    loop {
        match next_interesting(&s.h, "the slow reboot and reconnect").await {
            SessionEvent::Notice { message } => {
                assert_eq!(message, "web-01 is taking too long to reboot.");
                noticed = true;
            }
            SessionEvent::State(SessionState::Reconnecting { .. }) => {
                attempts += 1;
                if stopped_in_reconnect {
                    retried_after_stop = true;
                }
            }
            SessionEvent::GuestStatus {
                state: GuestPower::Stopped,
                ..
            } if attempts > 0 => stopped_in_reconnect = true,
            SessionEvent::State(SessionState::Connected) => break,
            SessionEvent::State(SessionState::GuestOff) => panic!("went off after a slow reboot"),
            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    assert!(noticed && stopped_in_reconnect && retried_after_stop);
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
}

/// Collects events until the session is connected, failing on off or close.
async fn until_connected(h: &SessionHandle, what: &str) -> Vec<SessionEvent> {
    let mut seen = Vec::new();
    loop {
        match next_interesting(h, what).await {
            SessionEvent::State(SessionState::Connected) => return seen,
            SessionEvent::State(SessionState::GuestOff) => panic!("went off"),
            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
            e => seen.push(e),
        }
    }
}

fn moved_notice(seen: &[SessionEvent]) -> bool {
    seen.iter().any(|e| {
        *e == SessionEvent::Notice {
            message: "web-01 is now on node pve2.".into(),
        }
    })
}

fn on(node: &str, vmid: u32, kind: GuestKind) -> GuestRef {
    GuestRef {
        node: node.into(),
        vmid,
        kind,
    }
}

#[tokio::test]
async fn a_guest_moved_before_opening_is_found_on_its_new_node_and_saved() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    server.migrate(VM_RUNNING, NODE2);
    let s = open(&env);
    let seen = until_connected(&s.h, "the console").await;
    assert!(moved_notice(&seen), "{seen:?}");
    assert_eq!(
        *env.moves.lock().unwrap(),
        vec![(
            on(NODE, VM_RUNNING, GuestKind::Qemu),
            on(NODE2, VM_RUNNING, GuestKind::Qemu)
        )]
    );
    assert_eq!(
        env.resolve().unwrap().guest.unwrap().guest,
        on(NODE2, VM_RUNNING, GuestKind::Qemu)
    );
    assert!(server
        .requests()
        .iter()
        .any(|r| r.path == format!("/nodes/{NODE2}/qemu/{VM_RUNNING}/vncproxy")));
}

#[tokio::test]
async fn a_guest_migrated_mid_session_reconnects_on_its_new_node() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    let s = open(&env);
    connected(&s.h).await;
    server.migrate(VM_RUNNING, NODE2);
    let seen = until_connected(&s.h, "the reconnect").await;
    assert!(
        seen.iter()
            .any(|e| matches!(e, SessionEvent::State(SessionState::Reconnecting { .. }))),
        "{seen:?}"
    );
    assert!(moved_notice(&seen), "{seen:?}");
    assert_eq!(server.node_of(VM_RUNNING).as_deref(), Some(NODE2));
    assert_eq!(env.moves.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_moved_guest_still_starting_on_its_new_node_is_waited_for() {
    // A container's migration (and an HA failover) restarts it: on the new
    // node it shows stopped for a moment, which mustn't look like "off".
    let (server, env) = trusted(Script::default(), CT_RUNNING, GuestKind::Lxc, good_token()).await;
    let s = open(&env);
    connected_at(&s.h, 800, 600).await;
    // Back to back on this test's one thread: the reconnect sees both at once.
    server.migrate(CT_RUNNING, NODE2);
    server.set_power(CT_RUNNING, Power::Stopped);
    let restart = async {
        // Past the first reconnect, which comes after a second.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        server.set_power(CT_RUNNING, Power::Running);
    };
    let (seen, ()) = tokio::join!(until_connected(&s.h, "the reconnect"), restart);
    assert!(
        seen.contains(&SessionEvent::GuestStatus {
            state: GuestPower::Stopped,
            uptime_secs: 0
        }),
        "{seen:?}"
    );
    assert_eq!(
        env.resolve().unwrap().guest.unwrap().guest,
        on(NODE2, CT_RUNNING, GuestKind::Lxc)
    );
}

#[tokio::test]
async fn a_move_the_vault_cannot_keep_is_still_followed_for_the_session() {
    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
    env.refuse_moves.store(true, Ordering::SeqCst);
    let s = open(&env);
    connected(&s.h).await;
    server.migrate(VM_RUNNING, NODE2);
    let seen = until_connected(&s.h, "the first reconnect").await;
    assert!(
        seen.iter()
            .any(|e| matches!(e, SessionEvent::Notice { message }
            if message.starts_with("Halo couldn't remember the guest's new node"))),
        "{seen:?}"
    );
    let lookups = count(&server, "cluster/resources");
    assert_eq!(lookups, 1);

    // The vault still says pve1, but the session goes straight to pve2.
    server.drop_connections();
    until_connected(&s.h, "the second reconnect").await;
    assert_eq!(count(&server, "cluster/resources"), lookups);
    assert_eq!(env.moves.lock().unwrap().len(), 1);
}

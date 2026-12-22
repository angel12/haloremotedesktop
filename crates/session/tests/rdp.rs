//! The RDP driver against the in-process test server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_rdp_testserver::{EndReason, RdpLog, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use halo_session::{
    Audio, AudioQueue, CertInfo, CertificateKind, CloseReason, CredentialAnswer,
    CredentialPromptKind, EnvError, InputEvent, PinnedCertInfo, PromptReason, RdpCredential,
    RdpDriver, RdpEnvironment, RdpOpen, RdpTarget, RemoteSize, SaveOffer, SessionEvent,
    SessionHandle, SessionManager, SessionState, TermSize,
};
use zeroize::Zeroizing;

#[derive(Default)]
struct Env {
    target: Mutex<Option<RdpTarget>>,
    pins: Mutex<Vec<(u16, CertInfo)>>,
    saved: Mutex<Vec<RdpCredential>>,
}

impl Env {
    fn new(target: RdpTarget) -> Arc<Self> {
        let env = Self::default();
        *env.target.lock().unwrap() = Some(target);
        Arc::new(env)
    }

    fn pinned(&self) -> Vec<String> {
        self.pins
            .lock()
            .unwrap()
            .iter()
            .map(|(_, c)| c.sha256.clone())
            .collect()
    }
}

impl RdpEnvironment for Env {
    fn resolve(&self) -> Result<RdpTarget, EnvError> {
        Ok(self.target.lock().unwrap().clone().unwrap())
    }

    fn pinned_cert(&self, _host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError> {
        Ok(self
            .pins
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == port)
            .map(|(_, c)| PinnedCertInfo {
                sha256: c.sha256.clone(),
                not_after_ms: c.not_after_ms,
            }))
    }

    fn pin_cert(&self, _host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError> {
        let mut pins = self.pins.lock().unwrap();
        pins.retain(|(p, _)| *p != port);
        pins.push((port, cert.clone()));
        Ok(())
    }

    fn save_typed(&self, typed: &RdpCredential) -> Result<(), EnvError> {
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16) -> RdpTarget {
    RdpTarget {
        host: "127.0.0.1".into(),
        port,
        nla: true,
        credential: None,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
        color_depth: 32,
        fixed_size: None,
        follow_window: true,
        audio: Audio::Local,
        clipboard: true,
        keyboard_layout: "auto".into(),
        remote_app: None,
    }
}

fn saved(password: &str) -> Option<RdpCredential> {
    Some(RdpCredential::new(
        USER,
        "",
        Zeroizing::new(password.into()),
    ))
}

fn answer(user: &str, pw: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: user.into(),
        secret: Zeroizing::new(pw.into()),
        save,
    })
}

const OPEN: RemoteSize = RemoteSize {
    width: 640,
    height: 480,
    scale_percent: 100,
};

struct Open {
    h: SessionHandle,
    fb: Arc<Framebuffer>,
    audio: Arc<AudioQueue>,
    _m: SessionManager,
}

fn open(env: &Arc<Env>) -> Open {
    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
    let fb = Arc::new(Framebuffer::new(1, 1));
    let audio = Arc::new(AudioQueue::default());
    let driver = RdpDriver::new(
        env.clone(),
        fb.clone(),
        audio.clone(),
        RdpOpen {
            size: OPEN,
            keyboard: "en-US".into(),
        },
    );
    let h = m.open(driver, TermSize::DEFAULT);
    Open {
        h,
        fb,
        audio,
        _m: m,
    }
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
            | SessionEvent::ClipboardFiles { .. }
            | SessionEvent::Cursor { .. } => continue,
            e => return e,
        }
    }
}

async fn log_until(server: &TestRdpServer, ok: impl Fn(&RdpLog) -> bool) -> RdpLog {
    for _ in 0..500 {
        let log = server.log();
        if ok(&log) {
            return log;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for the server");
}

async fn connected(h: &SessionHandle) {
    assert_eq!(
        next_interesting(h, "the connected state").await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(h, "the desktop size").await,
        SessionEvent::DesktopResized {
            width: 640,
            height: 480
        }
    );
}

#[tokio::test]
async fn the_certificate_is_asked_once_then_sign_in_saves() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(target(server.port()));
    let s = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id,
        kind,
        name_matches,
        trusted_by_system,
        ..
    } = next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    assert_eq!(kind, CertificateKind::New);
    assert!(name_matches && !trusted_by_system);
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        ..
    } = next_interesting(&s.h, "the credential prompt").await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: None
        }
    );
    assert_eq!(reason, PromptReason::Missing);
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, true));
    connected(&s.h).await;
    assert_eq!(s.fb.size(), (640, 480));
    assert_eq!(env.pinned().len(), 1);
    assert_eq!(*env.saved.lock().unwrap(), vec![saved(PASSWORD).unwrap()]);

    // A second session finds the pin and the saved password: no prompts.
    env.target.lock().unwrap().as_mut().unwrap().credential = saved(PASSWORD);
    let again = open(&env);
    connected(&again.h).await;
}

#[tokio::test]
async fn a_wrong_password_asks_again_with_the_reason() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved("wrong"),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        reason,
        message,
        kind,
        ..
    } = next_interesting(&s.h, "the credential prompt").await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(reason, PromptReason::Rejected);
    assert_eq!(
        message.as_deref(),
        Some("The user name or password is incorrect.")
    );
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: Some(USER.into())
        }
    );
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    assert!(
        env.saved.lock().unwrap().is_empty(),
        "not saved unless asked"
    );
}

#[tokio::test]
async fn a_changed_certificate_warns_and_declining_closes() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    let old = env.pinned()[0].clone();

    server.rotate_certificate();
    let again = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id, kind, ..
    } = next_interesting(&again.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    let CertificateKind::Changed { old_sha256, .. } = kind else {
        panic!("expected Changed, got {kind:?}");
    };
    assert_eq!(old_sha256, old);
    again.h.answer_trust(prompt_id, false);
    assert_eq!(
        next_interesting(&again.h, "the rejected-certificate close").await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
    assert_eq!(env.pinned(), vec![old], "the old pin stays");
}

#[tokio::test]
async fn a_dropped_connection_reconnects_without_asking() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(target(server.port()));
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt { prompt_id, .. } =
        next_interesting(&s.h, "the credential prompt").await
    else {
        panic!("expected a credential prompt");
    };
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    server.drop_connections();
    loop {
        match next_interesting(&s.h, "the reconnect").await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => {}
            SessionEvent::Reconnected { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        next_interesting(&s.h, "the connected state after reconnecting").await,
        SessionEvent::State(SessionState::Connected)
    );
    log_until(&server, |l| l.connections >= 3).await;
}

#[tokio::test]
async fn windows_ending_the_session_closes_with_its_reason() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    server.end_sessions(EndReason::LogoffByUser);
    loop {
        match next_interesting(&s.h, "the remote-closed reason").await {
            SessionEvent::Closed(reason) => {
                assert_eq!(
                    reason,
                    CloseReason::RemoteClosed {
                        exit_status: None,
                        message: Some("You signed out of Windows.".into()),
                    }
                );
                break;
            }
            SessionEvent::Clipboard { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn sound_input_and_resizes_flow() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;

    let chunk = tokio::time::timeout(Duration::from_secs(30), s.audio.next())
        .await
        .expect("timed out waiting for the first sound")
        .unwrap();
    assert_eq!(chunk.channels, 2);

    s.h.input(InputEvent::Key {
        usage: 0xe3,
        down: true,
    });
    s.h.input(InputEvent::Key {
        usage: 0xe3,
        down: false,
    });
    s.h.input(InputEvent::Text { text: "ü".into() });
    let log = log_until(&server, |l| l.keys.len() >= 2 && l.unicode.len() >= 2).await;
    assert_eq!(log.keys, vec![(true, 0x5b, true), (false, 0x5b, true)]);
    assert_eq!(log.unicode, vec![(true, 0xfc), (false, 0xfc)]);

    // The size it started at is not asked for again; a new one is.
    s.h.request_size(OPEN);
    s.h.request_size(RemoteSize {
        width: 1000,
        height: 700,
        scale_percent: 150,
    });
    let log = log_until(&server, |l| !l.layouts.is_empty()).await;
    assert_eq!(log.layouts, vec![(1000, 700, Some(150))]);
    loop {
        if let SessionEvent::DesktopResized { width, height } =
            next_interesting(&s.h, "the resized desktop").await
        {
            assert_eq!((width, height), (1000, 700));
            break;
        }
    }
}

#[tokio::test]
async fn a_fixed_resolution_ignores_size_requests() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        fixed_size: Some((800, 600)),
        audio: Audio::Off,
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    assert_eq!(
        next_interesting(&s.h, "the connected state").await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(&s.h, "the fixed desktop size").await,
        SessionEvent::DesktopResized {
            width: 800,
            height: 600
        }
    );
    s.h.request_size(RemoteSize {
        width: 1000,
        height: 700,
        scale_percent: 100,
    });
    s.h.input(InputEvent::Text { text: "x".into() });
    log_until(&server, |l| !l.unicode.is_empty()).await;
    assert!(server.log().layouts.is_empty());
    assert_eq!(server.log().waves_sent, 0, "no sound channel when off");
}

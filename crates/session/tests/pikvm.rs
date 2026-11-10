//! The GL.iNet / PiKVM driver end to end against the in-process fake kvmd.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_h264::{DecodeError, DecodedFrame, H264Decoder, StubDecoder};
use halo_pikvm_testserver::{Clip, HidEvent, Script, TestKvmd, PASSWORD, USER};
use halo_session::{
    CertInfo, CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, EnvError,
    InputEvent, MouseButton, PiKvmCredential, PiKvmDriver, PiKvmEnvironment, PiKvmLimits,
    PiKvmTarget, PinnedCertInfo, PromptReason, SaveOffer, SessionEvent, SessionHandle,
    SessionManager, SessionState, TermSize,
};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<PiKvmTarget>,
    pins: Mutex<Vec<(u16, PinnedCertInfo)>>,
    saved: Mutex<Vec<(String, String)>>,
}

impl Env {
    fn new(target: PiKvmTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(target),
            pins: Mutex::new(Vec::new()),
            saved: Mutex::new(Vec::new()),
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

    fn set_credential(&self, credential: Option<PiKvmCredential>) {
        self.target.lock().unwrap().credential = credential;
    }
}

impl PiKvmEnvironment for Env {
    fn resolve(&self) -> Result<PiKvmTarget, EnvError> {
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

    fn save_typed(&self, typed: &PiKvmCredential) -> Result<(), EnvError> {
        self.saved
            .lock()
            .unwrap()
            .push((typed.username.clone(), typed.password.to_string()));
        Ok(())
    }
}

fn credential(user: &str, password: &str) -> Option<PiKvmCredential> {
    Some(PiKvmCredential {
        username: user.into(),
        password: Zeroizing::new(password.into()),
    })
}

fn target(port: u16, credential: Option<PiKvmCredential>) -> PiKvmTarget {
    PiKvmTarget {
        host: "127.0.0.1".into(),
        port,
        view_only: false,
        credential,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
    }
}

fn answer(user: &str, password: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: user.into(),
        secret: Zeroizing::new(password.into()),
        save,
    })
}

/// Short limits, so tests run quickly. The silence limit stays generous: a
/// loaded machine mustn't lose a connection that only looks quiet.
const QUICK: PiKvmLimits = PiKvmLimits {
    silence: Duration::from_secs(5),
    ping: Duration::from_millis(50),
    connect: Duration::from_secs(2),
    queue: 4,
};

/// For the tests of silence itself, so a silent KVM is noticed in a moment.
const SHORT_SILENCE: PiKvmLimits = PiKvmLimits {
    silence: Duration::from_millis(500),
    ..QUICK
};

fn stub() -> Box<dyn H264Decoder> {
    Box::new(StubDecoder::new())
}

/// Decoders that fail like a device without H.264 support.
struct Refusing;

impl H264Decoder for Refusing {
    fn decode(
        &mut self,
        _au: &[u8],
        _f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        Err(DecodeError::Unsupported("no hardware decoder".into()))
    }

    fn reset(&mut self) {}
}

fn refusing() -> Box<dyn H264Decoder> {
    Box::new(Refusing)
}

/// A stand-in that counts the decoders still alive: a decoder is dropped when
/// its thread ends.
static ALIVE: AtomicUsize = AtomicUsize::new(0);

struct Counted(StubDecoder);

impl Counted {
    fn boxed() -> Box<dyn H264Decoder> {
        ALIVE.fetch_add(1, Ordering::SeqCst);
        Box::new(Counted(StubDecoder::new()))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

impl H264Decoder for Counted {
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        self.0.decode(au, f)
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

struct Open {
    h: SessionHandle,
    fb: Arc<Framebuffer>,
    _m: SessionManager,
}

fn open_with(env: &Arc<Env>, decoder: fn() -> Box<dyn H264Decoder>) -> Open {
    open_with_limits(env, decoder, QUICK)
}

fn open_with_limits(
    env: &Arc<Env>,
    decoder: fn() -> Box<dyn H264Decoder>,
    limits: PiKvmLimits,
) -> Open {
    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
    let fb = Arc::new(Framebuffer::new(1, 1));
    let driver = PiKvmDriver::new(env.clone(), fb.clone())
        .with_limits(limits)
        .with_decoder(decoder);
    let h = m.open(driver, TermSize::DEFAULT);
    Open { h, fb, _m: m }
}

fn open(env: &Arc<Env>) -> Open {
    open_with(env, stub)
}

/// A server, and an environment that already trusts its certificate.
async fn trusted(script: Script, credential: Option<PiKvmCredential>) -> (TestKvmd, Arc<Env>) {
    let server = TestKvmd::start(script).await;
    let env = Env::new(target(server.port(), credential));
    env.pin(server.port(), server.certificate_fingerprint());
    (server, env)
}

async fn signed_in() -> (TestKvmd, Arc<Env>) {
    trusted(Script::default(), credential(USER, PASSWORD)).await
}

async fn next(h: &SessionHandle, what: &str) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(30), h.next_event())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Skips the states that come before a prompt or the connection.
async fn next_interesting(h: &SessionHandle, what: &str) -> SessionEvent {
    loop {
        match next(h, what).await {
            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating) => {
                continue
            }
            e => return e,
        }
    }
}

/// Waits for the first event `pick` takes; a close in the meantime is a failure.
async fn wait_for<T>(
    h: &SessionHandle,
    what: &str,
    pick: impl Fn(&SessionEvent) -> Option<T>,
) -> T {
    loop {
        let event = next(h, what).await;
        if let Some(found) = pick(&event) {
            return found;
        }
        if let SessionEvent::Closed(reason) = event {
            panic!("closed while waiting for {what}: {reason:?}");
        }
    }
}

async fn wait_for_state(h: &SessionHandle, want: SessionState) {
    wait_for(h, "a state", |e| {
        matches!(e, SessionEvent::State(s) if *s == want).then_some(())
    })
    .await;
}

async fn connected_at(h: &SessionHandle, width: u32, height: u32) {
    assert_eq!(
        next_interesting(h, "the connected state").await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(h, "the desktop size").await,
        SessionEvent::DesktopResized { width, height }
    );
}

async fn connected(h: &SessionHandle) {
    connected_at(h, 320, 240).await;
}

/// Waits, through reconnect attempts, for the session to close.
async fn closed(h: &SessionHandle) -> CloseReason {
    loop {
        match next_interesting(h, "the close").await {
            SessionEvent::DesktopResized { .. }
            | SessionEvent::State(SessionState::Connected | SessionState::Reconnecting { .. }) => {
                continue
            }
            SessionEvent::Closed(reason) => return reason,
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// Waits for a condition on the fake's side, which fills in on other threads.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Lets a reconnect go ahead at once instead of after its backoff.
/// Any attempt: a reconnect that drops at once carries on the same backoff.
async fn reconnecting_then_connected(h: &SessionHandle) {
    wait_for(h, "reconnecting", |e| {
        matches!(e, SessionEvent::State(SessionState::Reconnecting { .. })).then_some(())
    })
    .await;
    h.reconnect();
    wait_for_state(h, SessionState::Connected).await;
}

/// Whether the framebuffer has been painted since the last look.
fn painted(fb: &Framebuffer) -> bool {
    let (_, damage) = fb.lock(8);
    fb.unlock();
    !damage.is_empty()
}

async fn frames_keep_landing(fb: &Framebuffer) {
    painted(fb);
    until("more frames", || painted(fb)).await;
}

#[tokio::test]
async fn the_certificate_and_login_are_asked_once_then_the_picture_arrives() {
    let server = TestKvmd::start(Script::default()).await;
    let env = Env::new(target(server.port(), None));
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
    assert!(server.logins().is_empty(), "nothing is sent before trust");
    s.h.answer_trust(prompt_id, true);

    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        can_save,
        ..
    } = next_interesting(&s.h, "the login prompt").await
    else {
        panic!("expected the login prompt");
    };
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: None
        }
    );
    assert_eq!(reason, PromptReason::Missing);
    assert!(can_save);
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, true));

    connected(&s.h).await;
    assert_eq!(s.fb.size(), (320, 240));
    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
    assert_eq!(
        *env.saved.lock().unwrap(),
        vec![(USER.to_owned(), PASSWORD.to_owned())]
    );
    assert_eq!(server.logins().len(), 1);
    frames_keep_landing(&s.fb).await;
}

#[tokio::test]
async fn a_declined_certificate_closes_without_signing_in() {
    let server = TestKvmd::start(Script::default()).await;
    let env = Env::new(target(server.port(), credential(USER, PASSWORD)));
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } =
        next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, false);
    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
    assert!(server.logins().is_empty());
    assert!(env.pinned().is_empty());
}

#[tokio::test]
async fn a_changed_certificate_is_asked_about_as_a_change() {
    let server = TestKvmd::start(Script::default()).await;
    let env = Env::new(target(server.port(), credential(USER, PASSWORD)));
    env.pin(server.port(), "AB:CD".into());
    let s = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id, kind, ..
    } = next_interesting(&s.h, "the certificate prompt").await
    else {
        panic!("expected the certificate prompt");
    };
    assert!(matches!(
        kind,
        CertificateKind::Changed { old_sha256, .. } if old_sha256 == "AB:CD"
    ));
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
}

#[tokio::test]
async fn a_certificate_that_changes_during_a_session_closes_it_on_reconnect() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    server.rotate_cert();
    server.drop_connections();
    wait_for_state(
        &s.h,
        SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1,
        },
    )
    .await;
    s.h.reconnect();
    assert_eq!(closed(&s.h).await, CloseReason::HostKeyChanged);
}

#[tokio::test]
async fn a_saved_login_signs_in_without_asking() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    assert_eq!(server.logins().len(), 1);
    assert!(server.logins()[0].ok);
    assert!(
        env.saved.lock().unwrap().is_empty(),
        "nothing typed, nothing saved"
    );
}

#[tokio::test]
async fn a_wrong_saved_password_asks_again_with_the_reason() {
    let (server, env) = trusted(Script::default(), credential(USER, "wrong")).await;
    let s = open(&env);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        ..
    } = next_interesting(&s.h, "the login prompt").await
    else {
        panic!("expected the login prompt");
    };
    assert_eq!(reason, PromptReason::Rejected);
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: Some(USER.into())
        }
    );
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    let ok: Vec<bool> = server.logins().iter().map(|l| l.ok).collect();
    assert_eq!(ok, vec![false, true]);
}

#[tokio::test]
async fn a_reconnect_never_asks_for_a_login() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    // The saved login stops working: the reconnect fails instead of asking.
    env.set_credential(credential(USER, "changed"));
    server.expire_tokens();
    server.drop_connections();
    s.h.reconnect();
    assert_eq!(
        closed(&s.h).await,
        CloseReason::AuthFailed(Some("The KVM refused the user name or password.".into()))
    );
}

#[tokio::test]
async fn a_kvm_without_h264_closes_as_unsupported() {
    let script = Script {
        h264: false,
        ..Script::default()
    };
    let (_server, env) = trusted(script, credential(USER, PASSWORD)).await;
    let s = open(&env);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Unsupported("This KVM doesn't offer H.264 video.".into())
    );
}

#[tokio::test]
async fn input_reaches_the_kvm_as_the_right_events() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    let input = |event| s.h.input(event);
    input(InputEvent::Key {
        usage: 0x04,
        down: true,
    });
    // Unknown usages and buttons the KVM has no name for are dropped.
    input(InputEvent::Key {
        usage: 0xFFFF,
        down: true,
    });
    input(InputEvent::Button {
        button: MouseButton::Back,
        down: true,
    });
    input(InputEvent::Button {
        button: MouseButton::Right,
        down: true,
    });
    input(InputEvent::PointerMove { x: 0, y: 0 });
    input(InputEvent::PointerMove { x: 319, y: 239 });
    input(InputEvent::Scroll { dx: 0.0, dy: 30.0 });
    input(InputEvent::Text {
        text: "echo hi\n".into(),
    });
    until("the input", || {
        server.hid_events().len() >= 5 && !server.printed().is_empty()
    })
    .await;
    assert_eq!(
        server.hid_events(),
        vec![
            HidEvent::Key {
                name: "KeyA".into(),
                down: true
            },
            HidEvent::Button {
                name: "right".into(),
                down: true
            },
            HidEvent::Move {
                x: -32768,
                y: -32768
            },
            HidEvent::Move { x: 32767, y: 32767 },
            // kvmd's wheel runs the other way: content scrolling down is negative.
            HidEvent::Wheel { dx: 0, dy: -3 },
        ]
    );
    assert_eq!(server.printed(), vec!["echo hi\n".to_owned()]);
}

#[tokio::test]
async fn a_burst_of_moves_is_thinned_and_ends_where_the_pointer_stopped() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    for x in 0..150 {
        s.h.input(InputEvent::PointerMove { x, y: 100 });
    }
    s.h.input(InputEvent::PointerMove { x: 319, y: 239 });
    until("the last move", || {
        server.hid_events().last() == Some(&HidEvent::Move { x: 32767, y: 32767 })
    })
    .await;
    assert!(
        server.hid_events().len() < 100,
        "{} moves sent",
        server.hid_events().len()
    );
}

#[tokio::test]
async fn view_only_sends_nothing() {
    let (server, env) = signed_in().await;
    env.target.lock().unwrap().view_only = true;
    let s = open(&env);
    connected(&s.h).await;
    s.h.input(InputEvent::Key {
        usage: 0x04,
        down: true,
    });
    s.h.input(InputEvent::PointerMove { x: 5, y: 5 });
    s.h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: true,
    });
    s.h.input(InputEvent::Scroll { dx: 0.0, dy: 50.0 });
    s.h.input(InputEvent::Text { text: "x".into() });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(server.hid_events().is_empty());
    assert!(server.printed().is_empty());
}

#[tokio::test]
async fn text_that_cant_be_typed_is_a_notice() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    server.expire_tokens();
    s.h.input(InputEvent::Text { text: "x".into() });
    let message = wait_for(&s.h, "a notice", |e| match e {
        SessionEvent::Notice { message } => Some(message.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        message,
        "Halo couldn't type the text: the KVM's sign-in expired."
    );
    assert!(server.printed().is_empty());
}

#[tokio::test]
async fn the_video_signal_is_reported_when_it_changes() {
    let (server, env) = signed_in().await;
    let s = open_with_limits(&env, stub, SHORT_SILENCE);
    connected(&s.h).await;
    server.set_signal(false);
    wait_for(&s.h, "no signal", |e| {
        matches!(e, SessionEvent::VideoSignal { online: false }).then_some(())
    })
    .await;
    server.set_signal(true);
    wait_for(&s.h, "the signal back", |e| {
        matches!(e, SessionEvent::VideoSignal { online: true }).then_some(())
    })
    .await;
    // Quiet video is not a lost connection: the pings keep it alive.
    tokio::time::sleep(SHORT_SILENCE.silence * 2).await;
    server.set_signal(false);
    wait_for(&s.h, "no signal again", |e| {
        matches!(e, SessionEvent::VideoSignal { online: false }).then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_silent_kvm_is_lost_and_the_session_recovers() {
    let (server, env) = signed_in().await;
    let s = open_with_limits(&env, stub, SHORT_SILENCE);
    connected(&s.h).await;
    server.set_silent(true);
    wait_for_state(
        &s.h,
        SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1,
        },
    )
    .await;
    server.set_silent(false);
    s.h.reconnect();
    wait_for_state(&s.h, SessionState::Connected).await;
    assert_eq!(server.logins().len(), 1, "the token was reused");
    frames_keep_landing(&s.fb).await;
}

#[tokio::test]
async fn a_silent_media_socket_is_lost_while_the_control_socket_talks() {
    let (server, env) = signed_in().await;
    let s = open_with_limits(&env, stub, SHORT_SILENCE);
    connected(&s.h).await;
    server.set_media_silent(true);
    tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_state(
            &s.h,
            SessionState::Reconnecting {
                attempt: 1,
                next_retry_secs: 1,
            },
        ),
    )
    .await
    .expect("the silent media socket ends the connection");
    server.set_media_silent(false);
    s.h.reconnect();
    wait_for_state(&s.h, SessionState::Connected).await;
    frames_keep_landing(&s.fb).await;
}

#[tokio::test]
async fn a_connect_that_fails_after_sign_in_keeps_the_token() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;
    server.set_refuse_sockets(true);
    server.drop_connections();
    reconnecting_then_connected_or_not(&s.h).await;
    server.set_refuse_sockets(false);
    s.h.reconnect();
    wait_for_state(&s.h, SessionState::Connected).await;
    assert_eq!(
        server.logins().len(),
        1,
        "a network failure doesn't throw the token away"
    );
    frames_keep_landing(&s.fb).await;
}

/// Lets a reconnect go ahead at once and waits for it to fail too.
async fn reconnecting_then_connected_or_not(h: &SessionHandle) {
    wait_for_state(
        h,
        SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1,
        },
    )
    .await;
    h.reconnect();
    wait_for(h, "the second attempt to fail", |e| {
        matches!(
            e,
            SessionEvent::State(SessionState::Reconnecting { attempt: 2, .. })
        )
        .then_some(())
    })
    .await;
}

#[tokio::test]
async fn dropped_connections_reconnect_with_the_same_token_then_log_in_again_quietly() {
    let (server, env) = signed_in().await;
    let s = open(&env);
    connected(&s.h).await;

    server.drop_connections();
    reconnecting_then_connected(&s.h).await;
    assert_eq!(
        server.logins().len(),
        1,
        "no new login while the token works"
    );
    frames_keep_landing(&s.fb).await;

    server.expire_tokens();
    server.drop_connections();
    reconnecting_then_connected(&s.h).await;
    assert_eq!(server.logins().len(), 2, "one quiet login");
    assert!(server.logins().iter().all(|l| l.ok));
    frames_keep_landing(&s.fb).await;
}

#[tokio::test]
async fn a_typed_login_is_remembered_for_reconnects() {
    let server = TestKvmd::start(Script::default()).await;
    let env = Env::new(target(server.port(), None));
    env.pin(server.port(), server.certificate_fingerprint());
    let s = open(&env);
    let SessionEvent::CredentialPrompt { prompt_id, .. } =
        next_interesting(&s.h, "the login prompt").await
    else {
        panic!("expected the login prompt");
    };
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    assert!(
        env.saved.lock().unwrap().is_empty(),
        "the user said don't save"
    );
    server.expire_tokens();
    server.drop_connections();
    reconnecting_then_connected(&s.h).await;
    assert_eq!(server.logins().len(), 2);
}

#[tokio::test]
async fn a_changing_picture_size_resizes_the_framebuffer() {
    let script = Script {
        clip: Clip::Resize,
        ..Script::default()
    };
    let (_server, env) = trusted(script, credential(USER, PASSWORD)).await;
    let s = open(&env);
    connected_at(&s.h, 160, 120).await;
    wait_for(&s.h, "the second size", |e| {
        (*e == SessionEvent::DesktopResized {
            width: 168,
            height: 100,
        })
        .then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_picture_that_wont_decode_asks_for_a_key_frame() {
    // A slice with no key frame before it: the decoder needs one.
    let unit = vec![0, 0, 0, 1, 0x41, 0x9a, 0x00, 0x00];
    let script = Script {
        clip: Clip::Custom(vec![unit]),
        ..Script::default()
    };
    let (server, env) = trusted(script, credential(USER, PASSWORD)).await;
    let s = open(&env);
    assert_eq!(
        next_interesting(&s.h, "connected").await,
        SessionEvent::State(SessionState::Connected)
    );
    // The first request is the connect's own.
    until("a second key frame request", || {
        server.keyframe_requests() >= 2
    })
    .await;
}

#[tokio::test]
async fn closing_signs_out_and_ends_the_decoder_thread() {
    let (server, env) = signed_in().await;
    let s = open_with(&env, Counted::boxed);
    connected(&s.h).await;
    assert_eq!(ALIVE.load(Ordering::SeqCst), 1);
    s.h.close();
    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
    assert_eq!(server.logouts(), 1);
    until("both sockets to close", || {
        server.control_sockets() == 0 && server.media_sockets() == 0
    })
    .await;
    until("the decoder thread to end", || {
        ALIVE.load(Ordering::SeqCst) == 0
    })
    .await;
}

#[tokio::test]
async fn a_device_that_cant_decode_closes_the_session() {
    let (_server, env) = signed_in().await;
    let s = open_with(&env, refusing);
    assert_eq!(
        closed(&s.h).await,
        CloseReason::Unsupported("This device can't decode the KVM's video.".into())
    );
}

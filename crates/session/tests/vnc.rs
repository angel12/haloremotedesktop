//! The VNC driver end to end against the in-process test server.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
use halo_session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, EnvError, InputEvent, InsecureKind,
    MouseButton, PromptReason, RemoteSize, SaveOffer, SessionEvent, SessionHandle, SessionManager,
    SessionState, TermSize, VncCredential, VncDriver, VncEnvironment, VncKind, VncSignIn,
    VncTarget,
};
use halo_vnc_testserver::{TestVncConfig, TestVncServer};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<VncTarget>,
    acks: Mutex<HashSet<(u16, InsecureKind)>>,
    saved: Mutex<Vec<VncCredential>>,
    locked: Mutex<bool>,
}

impl Env {
    fn new(target: VncTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(target),
            acks: Mutex::new(HashSet::new()),
            saved: Mutex::new(Vec::new()),
            locked: Mutex::new(false),
        })
    }

    fn ack(&self, port: u16, kind: InsecureKind) {
        self.acks.lock().unwrap().insert((port, kind));
    }

    fn acks(&self) -> HashSet<(u16, InsecureKind)> {
        self.acks.lock().unwrap().clone()
    }
}

impl VncEnvironment for Env {
    fn resolve(&self) -> Result<VncTarget, EnvError> {
        Ok(self.target.lock().unwrap().clone())
    }

    fn insecure_acked(&self, _host: &str, port: u16, kind: InsecureKind) -> Result<bool, EnvError> {
        if *self.locked.lock().unwrap() {
            return Err(EnvError::Locked);
        }
        Ok(self.acks.lock().unwrap().contains(&(port, kind)))
    }

    fn ack_insecure(&self, _host: &str, port: u16, kind: InsecureKind) -> Result<(), EnvError> {
        self.ack(port, kind);
        Ok(())
    }

    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError> {
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16, kind: VncKind, sign_in: VncSignIn) -> VncTarget {
    VncTarget {
        host: "127.0.0.1".into(),
        port,
        kind,
        sign_in,
        view_only: false,
        credential: None,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
    }
}

fn cred(user: &str, pw: &str) -> VncCredential {
    VncCredential {
        username: user.into(),
        password: Zeroizing::new(pw.into()),
    }
}

fn answer(user: &str, pw: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: user.into(),
        secret: Zeroizing::new(pw.into()),
        save,
    })
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn open(m: &SessionManager, env: &Arc<Env>, fb: &Arc<Framebuffer>) -> SessionHandle {
    m.open(VncDriver::new(env.clone(), fb.clone()), TermSize::DEFAULT)
}

async fn next(h: &SessionHandle) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(10), h.next_event())
        .await
        .expect("an event in time")
}

/// Skips states and cursor shapes until something else arrives.
async fn next_interesting(h: &SessionHandle) -> SessionEvent {
    loop {
        match next(h).await {
            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating)
            | SessionEvent::Cursor { .. } => continue,
            e => return e,
        }
    }
}

fn shows(fb: &Framebuffer, server: &TestVncServer) -> bool {
    let (w, h, want) = server.frame();
    fb.size() == (u32::from(w), u32::from(h))
        && fb.write(|p| {
            (0..u32::from(h)).all(|y| {
                (0..u32::from(w)).all(|x| {
                    let i = (y as usize * usize::from(w) + x as usize) * 4;
                    p.pixel(x, y)[..3] == want[i..i + 3]
                })
            })
        })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn screen_sharing_asks_once_signs_in_and_saves() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let env = Env::new(target(
        server.port(),
        VncKind::ScreenSharing,
        VncSignIn::MacUser,
    ));
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);

    let SessionEvent::InsecurePrompt {
        prompt_id, kind, ..
    } = next_interesting(&h).await
    else {
        panic!("expected the unencrypted prompt");
    };
    assert_eq!(kind, InsecureKind::Unencrypted);
    h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        can_save,
        ..
    } = next_interesting(&h).await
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
    assert!(can_save);
    h.answer_credential(prompt_id, answer("halo", "halo-test", true));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    until("the first frame", || shows(&fb, &server)).await;
    assert_eq!(*env.saved.lock().unwrap(), vec![cred("halo", "halo-test")]);
    assert_eq!(
        env.acks(),
        HashSet::from([(server.port(), InsecureKind::Unencrypted)])
    );
    assert_eq!(server.log().chosen_security, vec![SEC_ARD]);

    // A second session neither asks about encryption nor (with the saved
    // credential) for a password.
    h.close();
    env.target.lock().unwrap().credential = Some(cred("halo", "halo-test"));
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
}

#[tokio::test]
async fn a_rejected_vnc_password_asks_again() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let mut t = target(server.port(), VncKind::Vnc, VncSignIn::VncPassword);
    t.credential = Some(cred("", "wrong"));
    let env = Env::new(t);
    env.ack(server.port(), InsecureKind::Unencrypted);
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        message,
        ..
    } = next_interesting(&h).await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(
        kind,
        CredentialPromptKind::PasswordOnly { max_len: Some(8) }
    );
    assert_eq!(reason, PromptReason::Rejected);
    assert_eq!(message.as_deref(), Some("Authentication failed"));
    h.answer_credential(prompt_id, answer("ignored", "halotest", false));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert!(env.saved.lock().unwrap().is_empty(), "not asked to save");
    assert_eq!(server.log().chosen_security, vec![SEC_VNC, SEC_VNC]);
}

#[tokio::test]
async fn a_passwordless_server_is_approved_once() {
    let server = TestVncServer::start(TestVncConfig {
        security: vec![SEC_NONE],
        ..TestVncConfig::default()
    })
    .await;
    let env = Env::new(target(server.port(), VncKind::Vnc, VncSignIn::VncPassword));
    env.ack(server.port(), InsecureKind::Unencrypted);
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    let SessionEvent::InsecurePrompt {
        prompt_id, kind, ..
    } = next_interesting(&h).await
    else {
        panic!("expected the no-password prompt");
    };
    assert_eq!(kind, InsecureKind::NoPassword);
    h.answer_trust(prompt_id, true);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert!(env
        .acks()
        .contains(&(server.port(), InsecureKind::NoPassword)));
}

#[tokio::test]
async fn declining_or_a_missing_type_closes() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let env = Env::new(target(server.port(), VncKind::Vnc, VncSignIn::VncPassword));
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    let SessionEvent::InsecurePrompt { prompt_id, .. } = next_interesting(&h).await else {
        panic!("expected the unencrypted prompt");
    };
    h.answer_trust(prompt_id, false);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
    assert_eq!(server.log().connections, 0, "nothing was sent");

    let vnc_only = TestVncServer::start(TestVncConfig {
        security: vec![SEC_VNC],
        ..TestVncConfig::default()
    })
    .await;
    let env = Env::new(target(
        vnc_only.port(),
        VncKind::ScreenSharing,
        VncSignIn::MacUser,
    ));
    env.ack(vnc_only.port(), InsecureKind::Unencrypted);
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Closed(CloseReason::Unsupported("security type".into()))
    );
}

async fn connected_vnc(
    server: &TestVncServer,
    view_only: bool,
) -> (SessionManager, Arc<Env>, Arc<Framebuffer>, SessionHandle) {
    let mut t = target(server.port(), VncKind::Vnc, VncSignIn::VncPassword);
    t.credential = Some(cred("", "halotest"));
    t.view_only = view_only;
    let env = Env::new(t);
    env.ack(server.port(), InsecureKind::Unencrypted);
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    (m, env, fb, h)
}

#[tokio::test]
async fn input_becomes_keysyms_and_pointer_events() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, _fb, h) = connected_vnc(&server, false).await;
    h.input(InputEvent::Key {
        usage: 0x04,
        down: true,
    }); // a
    h.input(InputEvent::Key {
        usage: 0xE3,
        down: true,
    }); // ⌘ → Super_L
    h.input(InputEvent::Text { text: "éA".into() });
    h.input(InputEvent::PointerMove { x: 30, y: 40 });
    h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: true,
    });
    h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: false,
    });
    h.input(InputEvent::Scroll { dx: 0.0, dy: 25.0 });
    h.send_clipboard("from Halo".into());
    until("the clipboard", || server.log().cut_text.len() == 1).await;
    let log = server.log();
    assert_eq!(
        log.keys,
        vec![
            (true, 0x61),
            (true, 0xffeb),
            (true, 0xe9),
            (false, 0xe9),
            (true, 0xffe1),
            (true, 0x41),
            (false, 0x41),
            (false, 0xffe1)
        ]
    );
    assert_eq!(
        log.pointer,
        vec![
            (0, 30, 40),
            (1, 30, 40),
            (0, 30, 40),
            (16, 30, 40),
            (0, 30, 40),
            (16, 30, 40),
            (0, 30, 40),
        ]
    );
    assert_eq!(log.cut_text, vec!["from Halo".to_owned()]);

    server.send_clipboard("from the server");
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Clipboard {
            text: "from the server".into()
        }
    );
}

/// A connected Screen Sharing session with saved credentials, against a
/// server announcing Apple's revision.
async fn connected_mac(
    server: &TestVncServer,
    sign_in: VncSignIn,
    credential: VncCredential,
) -> (SessionManager, Arc<Env>, SessionHandle) {
    let mut t = target(server.port(), VncKind::ScreenSharing, sign_in);
    t.credential = Some(credential);
    let env = Env::new(t);
    env.ack(server.port(), InsecureKind::Unencrypted);
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    (m, env, h)
}

fn apple_server() -> TestVncConfig {
    TestVncConfig {
        apple_version: true,
        ..TestVncConfig::default()
    }
}

#[tokio::test]
async fn a_mac_user_session_speaks_apples_revision_and_syncs_the_clipboard() {
    let server = TestVncServer::start(apple_server()).await;
    let (_m, _env, h) = connected_mac(&server, VncSignIn::MacUser, cred("halo", "halo-test")).await;
    assert_eq!(server.log().versions, vec!["RFB 003.889"]);

    h.input(InputEvent::Key {
        usage: 0xE2,
        down: true,
    }); // ⌥ → Meta_L, the Mac's Option
    h.input(InputEvent::PointerMove { x: 30, y: 40 });
    h.input(InputEvent::Button {
        button: MouseButton::Right,
        down: true,
    });
    h.input(InputEvent::Scroll { dx: 0.0, dy: 25.0 });
    h.send_clipboard("from Halo ☕".into());
    until("the paste", || server.log().cut_text.len() == 1).await;
    until("the scroll", || server.log().scrolls.len() == 1).await;
    let log = server.log();
    assert_eq!(log.keys, vec![(true, 0xffe7)]);
    assert_eq!(log.pointer, vec![(0, 30, 40), (0b010, 30, 40)]);
    assert_eq!(log.scrolls, vec![(0, -25, 30, 40)]);
    assert_eq!(log.cut_text, vec!["from Halo ☕".to_owned()]);
    // The Mac's report of Halo's own paste is fetched and dropped.
    until("the echo's fetch", || server.log().fetches == 1).await;

    server.send_clipboard("from the Mac 🍎");
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Clipboard {
            text: "from the Mac 🍎".into()
        }
    );
}

#[tokio::test]
async fn a_screen_sharing_vnc_password_stays_on_3_8() {
    let server = TestVncServer::start(apple_server()).await;
    let (_m, _env, h) = connected_mac(&server, VncSignIn::VncPassword, cred("", "halotest")).await;
    h.send_clipboard("from Halo".into());
    until("the clipboard", || server.log().cut_text.len() == 1).await;
    let log = server.log();
    assert_eq!(log.versions, vec!["RFB 003.008"]);
    assert_eq!(log.chosen_security, vec![SEC_VNC]);
    assert_eq!(log.fetches, 0);
}

#[tokio::test]
async fn shift_and_caps_lock_send_capitals_and_symbols() {
    // QEMU (Proxmox's console) turns the guest's Caps Lock on when a lowercase
    // letter arrives with Shift held, so Shift+A has to send "A"; Apple's
    // server types the keysym's character, so Shift+1 has to send "!".
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, _fb, h) = connected_vnc(&server, false).await;
    for (usage, down) in [
        (0xE1, true), // Shift
        (0x04, true), // a
        (0x04, false),
        (0x1E, true), // 1
        (0x1E, false),
        (0xE1, false),
        (0x39, true), // Caps Lock
        (0x39, false),
        (0x05, true), // b
        (0x05, false),
    ] {
        h.input(InputEvent::Key { usage, down });
    }
    until("the keys", || server.log().keys.len() == 10).await;
    assert_eq!(
        server.log().keys,
        vec![
            (true, 0xffe1),
            (true, 0x41),
            (false, 0x41),
            (true, 0x21),
            (false, 0x21),
            (false, 0xffe1),
            (true, 0xffe5),
            (false, 0xffe5),
            (true, 0x42),
            (false, 0x42),
        ]
    );
}

#[tokio::test]
async fn view_only_sends_nothing() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, fb, h) = connected_vnc(&server, true).await;
    until("the first frame", || shows(&fb, &server)).await;
    h.input(InputEvent::Key {
        usage: 0x04,
        down: true,
    });
    h.input(InputEvent::PointerMove { x: 1, y: 1 });
    h.send_clipboard("secret".into());
    h.request_size(RemoteSize {
        width: 640,
        height: 480,
        scale_percent: 100,
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let log = server.log();
    assert!(log.keys.is_empty() && log.pointer.is_empty() && log.cut_text.is_empty());
    assert!(
        log.size_requests.is_empty(),
        "view-only never resizes the remote"
    );
}

/// Waits through a dropped connection's reconnect attempts for the close.
async fn closed_after_reconnecting(h: &SessionHandle) -> CloseReason {
    loop {
        match next_interesting(h).await {
            SessionEvent::DesktopResized { .. }
            | SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
            SessionEvent::Closed(reason) => return reason,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_reconnect_reads_the_saved_password_again_and_shows_the_refusal() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, env, _fb, h) = connected_vnc(&server, false).await;
    // The saved password changes (or is wrong now): the reconnect uses it, not
    // a copy from the first sign-in, and closes with the server's reason.
    env.target.lock().unwrap().credential = Some(cred("", "changed"));
    server.drop_connections();
    assert_eq!(
        closed_after_reconnecting(&h).await,
        CloseReason::AuthFailed(Some("Authentication failed".into()))
    );
}

#[tokio::test]
async fn approvals_stay_with_their_server() {
    let first = TestVncServer::start(TestVncConfig::default()).await;
    let second = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, env, _fb, h) = connected_vnc(&first, false).await;
    // The vault can't answer, and the connection now points elsewhere: the
    // first server's approval doesn't carry over, and a reconnect can't ask.
    *env.locked.lock().unwrap() = true;
    env.target.lock().unwrap().port = second.port();
    first.drop_connections();
    assert_eq!(
        closed_after_reconnecting(&h).await,
        CloseReason::TrustRejected
    );
    assert_eq!(second.log().connections, 0, "nothing was sent");
}

#[tokio::test]
async fn resize_and_reconnect_keep_the_framebuffer() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, fb, h) = connected_vnc(&server, false).await;
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    let epoch = fb.epoch();
    h.request_size(RemoteSize {
        width: 640,
        height: 480,
        scale_percent: 100,
    });
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 640,
            height: 480
        }
    );
    assert!(fb.epoch() > epoch);
    until("the resized frame", || shows(&fb, &server)).await;

    server.fill(0, 0, 20, 20, [9, 9, 9]);
    server.drop_connections();
    loop {
        match next_interesting(&h).await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
            SessionEvent::Reconnected { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    until("the frame after reconnecting", || shows(&fb, &server)).await;
    // The size asked for is asked again (once the server shows support);
    // the server already has it.
    until("the size asked again", || {
        server.log().size_requests.len() == 2
    })
    .await;
    assert_eq!(server.log().size_requests, vec![(640, 480), (640, 480)]);
    assert_eq!(server.log().signed_in, 2);
}

#[tokio::test]
async fn acks_from_the_vault_survive_a_lock_for_reconnects() {
    let server = TestVncServer::start(TestVncConfig {
        security: vec![SEC_NONE],
        ..TestVncConfig::default()
    })
    .await;
    let env = Env::new(target(server.port(), VncKind::Vnc, VncSignIn::VncPassword));
    env.ack(server.port(), InsecureKind::Unencrypted);
    env.ack(server.port(), InsecureKind::NoPassword);
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    *env.locked.lock().unwrap() = true;
    server.drop_connections();
    loop {
        match next_interesting(&h).await {
            SessionEvent::DesktopResized { .. } => continue,
            SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
            SessionEvent::Reconnected { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
}

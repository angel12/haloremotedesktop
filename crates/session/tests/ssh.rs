//! The SSH driver end to end against the in-process test server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, EnvError, HostKeyInfo, NetworkKind,
    PromptReason, SaveOffer, SavedCredential, SavedSecret, SessionEvent, SessionHandle,
    SessionManager, SessionState, SshDriver, SshEnvironment, SshTarget, TermSize, TrustKind, Typed,
};
use halo_ssh_testserver::{TestServer, TestUser};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<Result<SshTarget, EnvError>>,
    known: Mutex<HashMap<(String, u16), String>>,
    saved: Mutex<Vec<Typed>>,
    known_locked: Mutex<bool>,
    fail_trust: Mutex<bool>,
    fail_save: Mutex<bool>,
}

impl Env {
    fn new(target: SshTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(Ok(target)),
            known: Mutex::new(HashMap::new()),
            saved: Mutex::new(Vec::new()),
            known_locked: Mutex::new(false),
            fail_trust: Mutex::new(false),
            fail_save: Mutex::new(false),
        })
    }

    fn know(&self, port: u16, fingerprint: &str) {
        self.known
            .lock()
            .unwrap()
            .insert(("127.0.0.1".into(), port), fingerprint.into());
    }

    /// Makes known-host lookups fail as they do when the vault is locked.
    fn lock_known_hosts(&self) {
        *self.known_locked.lock().unwrap() = true;
    }

    /// Makes `trust_host` fail, as when the vault can't be written.
    fn fail_trust_host(&self) {
        *self.fail_trust.lock().unwrap() = true;
    }

    /// Makes `save_typed` fail.
    fn fail_save_typed(&self) {
        *self.fail_save.lock().unwrap() = true;
    }

    fn lock_vault(&self) {
        *self.target.lock().unwrap() = Err(EnvError::Locked);
    }
}

impl SshEnvironment for Env {
    fn resolve(&self) -> Result<SshTarget, EnvError> {
        self.target.lock().unwrap().clone()
    }

    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError> {
        if *self.known_locked.lock().unwrap() {
            return Err(EnvError::Locked);
        }
        Ok(self
            .known
            .lock()
            .unwrap()
            .get(&(host.to_owned(), port))
            .cloned())
    }

    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError> {
        if *self.fail_trust.lock().unwrap() {
            return Err(EnvError::Other("disk full.".into()));
        }
        self.known
            .lock()
            .unwrap()
            .insert((host.to_owned(), port), key.fingerprint.clone());
        Ok(())
    }

    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError> {
        if *self.fail_save.lock().unwrap() {
            return Err(EnvError::Locked);
        }
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16, credential: Option<SavedCredential>) -> SshTarget {
    SshTarget {
        host: "127.0.0.1".into(),
        port,
        term: "xterm-256color".into(),
        keepalive_secs: 30,
        initial_command: String::new(),
        credential,
        save_password: SaveOffer {
            can_save: true,
            replaces: false,
        },
        save_passphrase: SaveOffer::default(),
    }
}

fn saved_password(user: &str, pw: &str) -> SavedCredential {
    SavedCredential {
        name: "saved".into(),
        username: user.into(),
        secret: SavedSecret::Password(Zeroizing::new(pw.into())),
    }
}

fn open(m: &SessionManager, env: &Arc<Env>) -> SessionHandle {
    m.open(SshDriver::new(env.clone()), TermSize::DEFAULT)
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn host_fingerprint(s: &TestServer) -> String {
    halo_proto_ssh::fingerprint(&s.host_key())
}

async fn server() -> TestServer {
    TestServer::start(vec![
        TestUser::password("alice", "pw"),
        TestUser::otp("otto", "pw", "123"),
    ])
    .await
}

/// Collects output until `needle` appears; returns everything collected.
async fn wait_for_output(h: &SessionHandle, needle: &str) -> String {
    let mut seen = String::new();
    while !seen.contains(needle) {
        match h.next_event().await {
            SessionEvent::Output(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            SessionEvent::Closed(r) => panic!("closed early: {r:?} (output {seen:?})"),
            _ => {}
        }
    }
    seen
}

/// The next event that isn't output.
async fn next_non_output(h: &SessionHandle) -> SessionEvent {
    loop {
        match h.next_event().await {
            SessionEvent::Output(_) => continue,
            other => return other,
        }
    }
}

#[tokio::test]
async fn trusts_a_new_key_signs_in_and_runs_the_initial_command() {
    let s = server().await;
    let mut t = target(s.port(), Some(saved_password("alice", "pw")));
    t.initial_command = "uptime".into();
    let env = Env::new(t);
    let m = manager();
    let h = open(&m, &env);

    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    let SessionEvent::TrustPrompt {
        prompt_id,
        kind,
        fingerprint,
        port,
        ..
    } = h.next_event().await
    else {
        panic!("expected a trust prompt");
    };
    assert_eq!(kind, TrustKind::New);
    assert_eq!(port, s.port());
    assert_eq!(fingerprint, host_fingerprint(&s));
    h.answer_trust(prompt_id, true);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
    let output = wait_for_output(&h, "uptime").await;
    assert!(output.starts_with("welcome"), "{output:?}");
    assert_eq!(
        env.known
            .lock()
            .unwrap()
            .get(&("127.0.0.1".into(), s.port())),
        Some(&fingerprint)
    );
    assert_eq!(s.log().terms, vec!["xterm-256color".to_owned()]);
}

#[tokio::test]
async fn a_known_key_connects_without_asking_and_a_changed_one_warns() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
    drop(h);

    env.know(s.port(), "SHA256:something-else");
    let h = open(&m, &env);
    h.next_event().await;
    let SessionEvent::TrustPrompt {
        prompt_id, kind, ..
    } = h.next_event().await
    else {
        panic!("expected a trust prompt");
    };
    assert_eq!(
        kind,
        TrustKind::Changed {
            old_fingerprint: "SHA256:something-else".into()
        }
    );
    h.answer_trust(prompt_id, false);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test]
async fn a_prompted_password_is_saved_only_when_asked() {
    let s = server().await;
    for save in [true, false] {
        let env = Env::new(target(s.port(), None));
        env.know(s.port(), &host_fingerprint(&s));
        let m = manager();
        let h = open(&m, &env);
        h.next_event().await; // Connecting
        h.next_event().await; // Authenticating
        let SessionEvent::CredentialPrompt {
            prompt_id,
            kind,
            reason,
            can_save,
            saving_replaces,
            message,
        } = h.next_event().await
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
        assert!(!saving_replaces);
        assert_eq!(message, None, "SSH servers give no reason");
        h.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: Zeroizing::new("pw".into()),
                save,
            }),
        );
        assert_eq!(
            h.next_event().await,
            SessionEvent::State(SessionState::Connected)
        );
        let saved = env.saved.lock().unwrap().clone();
        if save {
            assert_eq!(
                saved,
                vec![Typed::Password {
                    username: "alice".into(),
                    password: Zeroizing::new("pw".into()),
                }]
            );
        } else {
            assert!(saved.is_empty());
        }
    }
}

#[tokio::test]
async fn cancelling_a_prompt_closes_as_user_closed() {
    let s = server().await;
    let env = Env::new(target(s.port(), None));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await;
    h.next_event().await;
    let SessionEvent::CredentialPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a credential prompt");
    };
    h.answer_credential(prompt_id, None);
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::UserClosed)
    );
}

#[tokio::test]
async fn keyboard_interactive_questions_become_prompts() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("otto", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await;
    h.next_event().await;
    let SessionEvent::KbdInteractivePrompt {
        prompt_id, prompts, ..
    } = h.next_event().await
    else {
        panic!("expected a keyboard-interactive prompt");
    };
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].echo);
    h.answer_kbd(prompt_id, Some(vec!["pw".into(), "123".into()]));
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connected)
    );
}

#[tokio::test]
async fn reconnects_reuse_typed_answers_and_survive_a_locked_vault() {
    let s = server().await;
    let env = Env::new(target(s.port(), None));
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await; // Connecting
    let SessionEvent::TrustPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, true);
    h.next_event().await; // Authenticating
    let SessionEvent::CredentialPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a credential prompt");
    };
    h.answer_credential(
        prompt_id,
        Some(CredentialAnswer {
            username: "alice".into(),
            secret: Zeroizing::new("pw".into()),
            save: false,
        }),
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );

    env.lock_vault();
    s.drop_connections();
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting {
            attempt: 1,
            next_retry_secs: 1
        })
    );
    // No trust or credential prompt: the key and the answer are remembered.
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::Reconnected { .. }
    ));
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    wait_for_output(&h, "welcome").await;
    assert_eq!(s.log().connections, 2);
}

#[tokio::test]
async fn a_new_host_key_during_a_reconnect_stops_at_the_warning() {
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );

    s.rotate_host_key();
    s.drop_connections();
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    let SessionEvent::TrustPrompt {
        prompt_id, kind, ..
    } = next_non_output(&h).await
    else {
        panic!("expected a trust prompt");
    };
    assert!(matches!(kind, TrustKind::Changed { .. }));
    h.answer_trust(prompt_id, false);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test]
async fn a_changed_key_with_the_vault_locked_is_changed_not_new() {
    let s = server().await;
    let first = host_fingerprint(&s);
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connecting)
    );
    let SessionEvent::TrustPrompt { prompt_id, .. } = next_non_output(&h).await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, true);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );

    env.lock_known_hosts();
    s.rotate_host_key();
    s.drop_connections();
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    let SessionEvent::TrustPrompt {
        prompt_id, kind, ..
    } = next_non_output(&h).await
    else {
        panic!("expected a trust prompt");
    };
    assert_eq!(
        kind,
        TrustKind::Changed {
            old_fingerprint: first
        }
    );
    h.answer_trust(prompt_id, false);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::Closed(CloseReason::HostKeyChanged)
    );
}

#[tokio::test]
async fn an_unknown_host_fails_without_retrying() {
    let env = Env::new(SshTarget {
        host: "halo-test.invalid".into(),
        ..target(22, None)
    });
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        h.next_event().await,
        SessionEvent::State(SessionState::Connecting)
    );
    assert_eq!(
        h.next_event().await,
        SessionEvent::Closed(CloseReason::Network(NetworkKind::Dns))
    );
}

#[tokio::test]
async fn a_big_paste_is_echoed_in_full_and_close_still_works() {
    const PASTE: usize = 6 << 20;
    const WELCOME: usize = b"welcome\r\n".len();
    let s = server().await;
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.know(s.port(), &host_fingerprint(&s));
    let m = manager();
    let h = open(&m, &env);
    loop {
        match h.next_event().await {
            SessionEvent::State(SessionState::Connected) => break,
            SessionEvent::Closed(r) => panic!("closed early: {r:?}"),
            _ => {}
        }
    }
    // No line break, so the shell never sees an `exit` line.
    h.send(vec![b'a'; PASTE]);
    let mut got = 0;
    let echoed = tokio::time::timeout(Duration::from_secs(30), async {
        while got < WELCOME + PASTE {
            match h.next_event().await {
                SessionEvent::Output(bytes) => got += bytes.len(),
                SessionEvent::Closed(r) => panic!("closed early: {r:?}"),
                _ => {}
            }
        }
    })
    .await;
    assert!(
        echoed.is_ok(),
        "stalled after {got} of {} bytes",
        WELCOME + PASTE
    );
    assert_eq!(got, WELCOME + PASTE);
    assert_eq!(s.log().received.len(), PASTE);

    h.close();
    let closed = tokio::time::timeout(Duration::from_secs(5), next_non_output(&h)).await;
    assert_eq!(closed, Ok(SessionEvent::Closed(CloseReason::UserClosed)));
}

#[tokio::test]
async fn a_failed_host_key_save_is_a_notice_and_the_key_is_still_remembered() {
    let s = server().await;
    let first = host_fingerprint(&s);
    let env = Env::new(target(s.port(), Some(saved_password("alice", "pw"))));
    env.fail_trust_host();
    let m = manager();
    let h = open(&m, &env);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connecting)
    );
    let SessionEvent::TrustPrompt { prompt_id, .. } = next_non_output(&h).await else {
        panic!("expected a trust prompt");
    };
    h.answer_trust(prompt_id, true);
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::Notice {
            message: "Halo couldn't remember this host key: disk full.".into()
        }
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Authenticating)
    );
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert!(env.known.lock().unwrap().is_empty());

    // The vault never learned key A, but this session did: a new key is a change.
    s.rotate_host_key();
    s.drop_connections();
    assert!(matches!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Reconnecting { .. })
    ));
    let SessionEvent::TrustPrompt { kind, .. } = next_non_output(&h).await else {
        panic!("expected a trust prompt");
    };
    assert_eq!(
        kind,
        TrustKind::Changed {
            old_fingerprint: first
        }
    );
}

#[tokio::test]
async fn a_failed_password_save_is_a_notice_without_the_password() {
    let s = server().await;
    let env = Env::new(target(s.port(), None));
    env.know(s.port(), &host_fingerprint(&s));
    env.fail_save_typed();
    let m = manager();
    let h = open(&m, &env);
    h.next_event().await; // Connecting
    h.next_event().await; // Authenticating
    let SessionEvent::CredentialPrompt { prompt_id, .. } = h.next_event().await else {
        panic!("expected a credential prompt");
    };
    h.answer_credential(
        prompt_id,
        Some(CredentialAnswer {
            username: "alice".into(),
            secret: Zeroizing::new("pw".into()),
            save: true,
        }),
    );
    let SessionEvent::Notice { message } = next_non_output(&h).await else {
        panic!("expected a notice");
    };
    assert_eq!(
        message,
        "Halo couldn't save the password: the vault is locked."
    );
    assert!(!message.contains("pw"));
    assert_eq!(
        next_non_output(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
}

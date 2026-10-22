use std::collections::VecDeque;
use std::sync::Arc;

use halo_proto_ssh::{
    authenticate, connect, parse_private_key, AuthOutcome, BoxFuture, ConnectParams, Connection,
    HostKeyCheck, HostKeyInfo, KbdPrompt, NoPrompts, PromptReason, Prompter, SavedCredential,
    SavedSecret, Secret, Typed,
};
use halo_ssh_testserver::{TestServer, TestUser};
use zeroize::Zeroizing;

struct TrustAll;

impl HostKeyCheck for TrustAll {
    fn check(&self, _: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
}

/// Answers prompts from queues and records what was asked.
#[derive(Default)]
struct Script {
    logins: VecDeque<Option<(&'static str, &'static str)>>,
    passphrases: VecDeque<Option<&'static str>>,
    kbd: VecDeque<Option<Vec<&'static str>>>,
    asked: Vec<String>,
}

impl Prompter for Script {
    fn username_password(
        &mut self,
        hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        self.asked
            .push(format!("login {reason:?} {}", hint.unwrap_or_default()));
        let answer = self.logins.pop_front().expect("unexpected login prompt");
        Box::pin(async move { answer.map(|(u, p)| (u.to_owned(), secret(p))) })
    }

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>> {
        self.asked.push(format!("passphrase {reason:?} {key_name}"));
        let answer = self
            .passphrases
            .pop_front()
            .expect("unexpected passphrase prompt");
        Box::pin(async move { answer.map(secret) })
    }

    fn kbd_interactive(
        &mut self,
        name: String,
        _instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        let texts: Vec<String> = prompts.iter().map(|p| p.text.clone()).collect();
        self.asked.push(format!("kbd {name}: {}", texts.join("|")));
        let answer = self.kbd.pop_front().expect("unexpected kbd prompt");
        Box::pin(async move { answer.map(|a| a.into_iter().map(secret).collect()) })
    }
}

fn secret(s: &str) -> Secret {
    Zeroizing::new(s.to_owned())
}

fn password(user: &str, pw: &str) -> SavedCredential {
    SavedCredential {
        name: "saved".into(),
        username: user.into(),
        secret: SavedSecret::Password(secret(pw)),
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn key_credential(fixture_name: &str, passphrase: Option<&str>) -> SavedCredential {
    SavedCredential {
        name: "laptop key".into(),
        username: "kim".into(),
        secret: SavedSecret::Key {
            private_key: secret(&fixture(fixture_name)),
            passphrase: passphrase.map(secret),
        },
    }
}

async fn server() -> TestServer {
    let enc = parse_private_key(&fixture("ed25519_enc"), Some("fixture-pass")).unwrap();
    TestServer::start(vec![
        TestUser::password("alice", "pw"),
        TestUser::kbd_only("kay", "pw"),
        TestUser::otp("otto", "pw", "123"),
        TestUser::key("kim", enc.public_key().clone()),
    ])
    .await
}

async fn conn(server: &TestServer) -> Connection {
    connect(
        &ConnectParams::new("127.0.0.1", server.port()),
        Arc::new(TrustAll),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_saved_password_signs_in_without_asking() {
    let s = server().await;
    let mut script = Script::default();
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert!(script.asked.is_empty());
}

#[tokio::test]
async fn a_rejected_saved_password_asks_once_with_the_username() {
    let s = server().await;
    let mut script = Script {
        logins: [Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "old")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::Password {
                username: "alice".into(),
                password: secret("pw"),
            })
        }
    );
    assert_eq!(script.asked, vec!["login Rejected alice"]);

    let mut script = Script {
        logins: [Some(("alice", "still-wrong"))].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("alice", "old")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Failed);
    assert_eq!(script.asked.len(), 1, "only one re-prompt");
}

#[tokio::test]
async fn nothing_saved_asks_missing_then_rejected_once() {
    let s = server().await;
    let mut script = Script {
        logins: [Some(("alice", "wrong")), Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, None, None, &mut script)
        .await
        .unwrap();
    assert!(matches!(out, AuthOutcome::Success { typed: Some(_) }));
    assert_eq!(script.asked, vec!["login Missing ", "login Rejected alice"]);

    let mut script = Script {
        logins: [None].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, None, None, &mut script)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Cancelled);
}

#[tokio::test]
async fn a_password_also_answers_a_lone_keyboard_interactive_prompt() {
    let s = server().await;
    let mut script = Script::default();
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("kay", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert!(script.asked.is_empty());
}

#[tokio::test]
async fn other_keyboard_interactive_questions_go_to_the_user() {
    let s = server().await;
    let mut script = Script {
        kbd: [Some(vec!["pw", "123"])].into(),
        ..Script::default()
    };
    let out = authenticate(
        &mut conn(&s).await,
        Some(&password("otto", "pw")),
        None,
        &mut script,
    )
    .await
    .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });
    assert_eq!(script.asked, vec!["kbd Test sign-in: Password: |Code: "]);
}

#[tokio::test]
async fn keys_sign_in_and_ask_for_a_missing_passphrase() {
    let s = server().await;
    let mut script = Script::default();
    let saved = key_credential("ed25519_enc", Some("fixture-pass"));
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });

    let mut script = Script {
        passphrases: [Some("nope"), Some("fixture-pass")].into(),
        ..Script::default()
    };
    let saved = key_credential("ed25519_enc", None);
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert_eq!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::KeyPassphrase(secret("fixture-pass")))
        }
    );
    assert_eq!(
        script.asked,
        vec![
            "passphrase Missing laptop key",
            "passphrase Rejected laptop key"
        ]
    );
}

#[tokio::test]
async fn a_refused_key_falls_back_to_a_password_prompt() {
    let s = server().await;
    let mut saved = key_credential("ed25519", None);
    saved.username = "alice".into();
    let mut script = Script {
        logins: [Some(("alice", "pw"))].into(),
        ..Script::default()
    };
    let out = authenticate(&mut conn(&s).await, Some(&saved), None, &mut script)
        .await
        .unwrap();
    assert!(matches!(
        out,
        AuthOutcome::Success {
            typed: Some(Typed::Password { .. })
        }
    ));
    assert_eq!(script.asked, vec!["login Rejected alice"]);
}

#[tokio::test]
async fn retained_answers_are_reused_without_prompts() {
    let s = server().await;
    let retained = Typed::Password {
        username: "alice".into(),
        password: secret("pw"),
    };
    let out = authenticate(&mut conn(&s).await, None, Some(&retained), &mut NoPrompts)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Success { typed: None });

    let saved = key_credential("ed25519_enc", None);
    let retained = Typed::KeyPassphrase(secret("fixture-pass"));
    let out = authenticate(
        &mut conn(&s).await,
        Some(&saved),
        Some(&retained),
        &mut NoPrompts,
    )
    .await
    .unwrap();
    assert!(matches!(out, AuthOutcome::Success { .. }));

    let out = authenticate(&mut conn(&s).await, None, None, &mut NoPrompts)
        .await
        .unwrap();
    assert_eq!(out, AuthOutcome::Cancelled);
}

#[test]
fn debug_output_hides_secrets() {
    let saved = password("alice", "hunter2");
    let typed = Typed::Password {
        username: "alice".into(),
        password: secret("hunter2"),
    };
    for text in [format!("{saved:?}"), format!("{typed:?}")] {
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("alice"), "{text}");
    }
}

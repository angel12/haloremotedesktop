use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::events::{
    CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion, PromptReason, SessionEvent,
    TrustKind,
};
use crate::queue::EventQueue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRequest {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub kind: TrustKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRequest {
    pub kind: CredentialPromptKind,
    pub reason: PromptReason,
    pub can_save: bool,
    pub saving_replaces: bool,
    /// What the server said when it refused the last attempt, if anything.
    pub message: Option<String>,
}

enum Pending {
    Trust(oneshot::Sender<bool>),
    Credential(oneshot::Sender<Option<CredentialAnswer>>),
    Kbd(oneshot::Sender<Option<Vec<Zeroizing<String>>>>),
}

/// Turns a question into a prompt event and waits for the UI's answer.
/// A prompt whose waiter goes away (the session closed) is forgotten, and
/// answers to unknown or already-answered prompts are ignored.
pub struct Prompts {
    queue: Arc<EventQueue>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
}

/// Removes a prompt when its waiter finishes or is dropped.
struct Registration<'a> {
    prompts: &'a Prompts,
    id: u64,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.prompts.lock().remove(&self.id);
    }
}

impl Prompts {
    pub fn new(queue: Arc<EventQueue>) -> Self {
        Self {
            queue,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register(&self, pending: Pending) -> Registration<'_> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().insert(id, pending);
        Registration { prompts: self, id }
    }

    /// Prompts waiting for an answer.
    pub fn pending_count(&self) -> usize {
        self.lock().len()
    }

    /// `false` if declined or the prompt went away.
    pub async fn trust(&self, req: TrustRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Trust(tx));
        self.queue.push(SessionEvent::TrustPrompt {
            prompt_id: reg.id,
            host: req.host,
            port: req.port,
            key_type: req.key_type,
            fingerprint: req.fingerprint,
            kind: req.kind,
        });
        rx.await.unwrap_or(false)
    }

    /// Asks to go ahead with an insecure connection. Answered like a trust
    /// prompt; `false` if declined or the prompt went away.
    pub async fn insecure(&self, host: String, port: u16, kind: InsecureKind) -> bool {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Trust(tx));
        self.queue.push(SessionEvent::InsecurePrompt {
            prompt_id: reg.id,
            host,
            port,
            kind,
        });
        rx.await.unwrap_or(false)
    }

    /// `None` if cancelled.
    pub async fn credential(&self, req: CredentialRequest) -> Option<CredentialAnswer> {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Credential(tx));
        self.queue.push(SessionEvent::CredentialPrompt {
            prompt_id: reg.id,
            kind: req.kind,
            reason: req.reason,
            can_save: req.can_save,
            saving_replaces: req.saving_replaces,
            message: req.message,
        });
        rx.await.ok().flatten()
    }

    /// `None` if cancelled.
    pub async fn kbd(
        &self,
        name: String,
        instructions: String,
        prompts: Vec<KbdQuestion>,
    ) -> Option<Vec<Zeroizing<String>>> {
        let (tx, rx) = oneshot::channel();
        let reg = self.register(Pending::Kbd(tx));
        self.queue.push(SessionEvent::KbdInteractivePrompt {
            prompt_id: reg.id,
            name,
            instructions,
            prompts,
        });
        rx.await.ok().flatten()
    }

    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Trust(_))) {
            if let Some(Pending::Trust(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(trust);
            }
        }
    }

    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Credential(_))) {
            if let Some(Pending::Credential(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(answer);
            }
        }
    }

    pub fn answer_kbd(&self, prompt_id: u64, answers: Option<Vec<String>>) {
        let answers = answers.map(|a| a.into_iter().map(Zeroizing::new).collect());
        let mut pending = self.lock();
        if matches!(pending.get(&prompt_id), Some(Pending::Kbd(_))) {
            if let Some(Pending::Kbd(tx)) = pending.remove(&prompt_id) {
                let _ = tx.send(answers);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn setup() -> (Arc<EventQueue>, Arc<Prompts>) {
        let queue = Arc::new(EventQueue::new());
        let prompts = Arc::new(Prompts::new(queue.clone()));
        (queue, prompts)
    }

    fn trust_request() -> TrustRequest {
        TrustRequest {
            host: "db01".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            kind: TrustKind::New,
        }
    }

    #[tokio::test]
    async fn a_trust_prompt_round_trips() {
        let (queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.trust(trust_request()).await }
        });
        let SessionEvent::TrustPrompt {
            prompt_id, host, ..
        } = queue.next().await
        else {
            panic!("expected a trust prompt");
        };
        assert_eq!(host, "db01");
        prompts.answer_credential(prompt_id, None); // wrong kind: ignored
        prompts.answer_trust(prompt_id + 100, false); // unknown id: ignored
        prompts.answer_trust(prompt_id, true);
        assert!(waiter.await.unwrap());
        assert_eq!(prompts.pending_count(), 0);
    }

    #[tokio::test]
    async fn credential_and_kbd_answers_arrive() {
        let (queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move {
                prompts
                    .credential(CredentialRequest {
                        kind: CredentialPromptKind::UsernamePassword {
                            username_hint: None,
                        },
                        reason: PromptReason::Missing,
                        can_save: true,
                        saving_replaces: false,
                        message: None,
                    })
                    .await
            }
        });
        let SessionEvent::CredentialPrompt {
            prompt_id,
            can_save,
            ..
        } = queue.next().await
        else {
            panic!("expected a credential prompt");
        };
        assert!(can_save);
        prompts.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: "alice".into(),
                secret: Zeroizing::new("pw".into()),
                save: true,
            }),
        );
        let answer = waiter.await.unwrap().unwrap();
        assert_eq!(answer.username, "alice");
        assert!(answer.save);

        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.kbd("OTP".into(), String::new(), Vec::new()).await }
        });
        let SessionEvent::KbdInteractivePrompt { prompt_id, .. } = queue.next().await else {
            panic!("expected a kbd prompt");
        };
        prompts.answer_kbd(prompt_id, Some(vec!["123".into()]));
        let answers = waiter.await.unwrap().unwrap();
        assert_eq!(answers[0].as_str(), "123");
    }

    #[tokio::test]
    async fn an_insecure_prompt_is_answered_like_trust() {
        let (queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move {
                prompts
                    .insecure("mac".into(), 5900, InsecureKind::Unencrypted)
                    .await
            }
        });
        let SessionEvent::InsecurePrompt {
            prompt_id,
            port,
            kind,
            ..
        } = queue.next().await
        else {
            panic!("expected an insecure prompt");
        };
        assert_eq!((port, kind), (5900, InsecureKind::Unencrypted));
        prompts.answer_trust(prompt_id, true);
        assert!(waiter.await.unwrap());
    }

    #[tokio::test]
    async fn a_dropped_waiter_forgets_its_prompt() {
        let (_queue, prompts) = setup();
        let waiter = tokio::spawn({
            let prompts = prompts.clone();
            async move { prompts.trust(trust_request()).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(prompts.pending_count(), 1);
        waiter.abort();
        let _ = waiter.await;
        assert_eq!(prompts.pending_count(), 0);
    }
}

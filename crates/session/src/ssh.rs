use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_proto_ssh::{
    authenticate, connect, AuthOutcome, BoxFuture, ConnectParams, HostKeyCheck, HostKeyInfo,
    KbdPrompt, NoPrompts, PromptReason, Prompter, SavedCredential, Secret, ShellEvent, ShellReader,
    ShellWriter, SshError, Typed,
};

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{CredentialPromptKind, KbdQuestion, NetworkKind, SessionEvent, SessionState};
use crate::events::{TermSize, TrustKind};
use crate::prompts::{CredentialRequest, Prompts, TrustRequest};

/// Whether a prompt offers "Save", and whether saving replaces a saved credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveOffer {
    pub can_save: bool,
    pub replaces: bool,
}

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub term: String,
    /// 0 turns keepalive off.
    pub keepalive_secs: u32,
    /// Typed into the shell once it opens; empty for none.
    pub initial_command: String,
    pub credential: Option<SavedCredential>,
    pub save_password: SaveOffer,
    pub save_passphrase: SaveOffer,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvError {
    #[error("the vault is locked")]
    Locked,
    #[error("{0}")]
    Other(String),
}

/// The vault, as seen by an SSH session. Implemented by the FFI over `HaloCore`.
pub trait SshEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<SshTarget, EnvError>;
    /// The trusted fingerprint for `(host, port)`, if any.
    fn known_host(&self, host: &str, port: u16) -> Result<Option<String>, EnvError>;
    fn trust_host(&self, host: &str, port: u16, key: &HostKeyInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &Typed) -> Result<(), EnvError>;
}

/// SSH for the session layer. Keeps, for the life of the session, what the
/// user typed and the host key they accepted, so reconnects never ask again.
pub struct SshDriver<E: SshEnvironment> {
    env: Arc<E>,
    typed: Option<Typed>,
    accepted: Option<HostKeyInfo>,
    /// The last target resolved, used when the vault is locked during a reconnect.
    cached: Option<SshTarget>,
}

impl<E: SshEnvironment> SshDriver<E> {
    pub fn new(env: Arc<E>) -> Self {
        Self {
            env,
            typed: None,
            accepted: None,
            cached: None,
        }
    }
}

fn network(kind: NetworkKind) -> ConnectError {
    ConnectError::Network(kind)
}

fn from_ssh(e: SshError) -> ConnectError {
    match e {
        SshError::Dns => network(NetworkKind::Dns),
        SshError::Refused => network(NetworkKind::Refused),
        SshError::Timeout => network(NetworkKind::Timeout),
        SshError::Unreachable => network(NetworkKind::Unreachable),
        SshError::Lost => network(NetworkKind::Lost),
        SshError::HostKeyRejected => ConnectError::TrustRejected,
        SshError::Unsupported(what) => ConnectError::Unsupported(what),
        SshError::Protocol(what) => ConnectError::Internal(what),
    }
}

/// "Halo couldn't <what>: <error>." with exactly one closing full stop.
pub(crate) fn notice_text(what: &str, e: &EnvError) -> String {
    let reason = e.to_string();
    format!("Halo couldn't {what}: {}.", reason.trim_end_matches('.'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GateOutcome {
    Accepted(HostKeyInfo),
    Declined { changed: bool },
}

struct TrustGate<E: SshEnvironment> {
    env: Arc<E>,
    prompts: Arc<Prompts>,
    host: String,
    port: u16,
    accepted: Option<HostKeyInfo>,
    outcome: Mutex<Option<GateOutcome>>,
    /// Non-fatal problems, pushed as notices once `connect` returns.
    notices: Mutex<Vec<String>>,
}

impl<E: SshEnvironment> TrustGate<E> {
    fn set(&self, outcome: GateOutcome) {
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    }

    fn notice(&self, message: String) {
        self.notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(message);
    }

    fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn outcome(&self) -> Option<GateOutcome> {
        self.outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl<E: SshEnvironment> HostKeyCheck for TrustGate<E> {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            if self.accepted.as_ref() == Some(&key) {
                self.set(GateOutcome::Accepted(key));
                return true;
            }
            // A key that differs from one accepted earlier in this session is
            // a change, whatever the vault says (it may be locked, or the earlier
            // save may have failed). Otherwise an unreadable vault can't be
            // checked: ask as if the host were new.
            let earlier = self.accepted.as_ref().map(|old| TrustKind::Changed {
                old_fingerprint: old.fingerprint.clone(),
            });
            let kind = match self.env.known_host(&self.host, self.port) {
                Ok(Some(fp)) if fp == key.fingerprint => {
                    self.set(GateOutcome::Accepted(key));
                    return true;
                }
                Ok(Some(old_fingerprint)) => TrustKind::Changed { old_fingerprint },
                Ok(None) | Err(_) => earlier.unwrap_or(TrustKind::New),
            };
            let changed = matches!(kind, TrustKind::Changed { .. });
            let trusted = self
                .prompts
                .trust(TrustRequest {
                    host: self.host.clone(),
                    port: self.port,
                    key_type: key.key_type.clone(),
                    fingerprint: key.fingerprint.clone(),
                    kind,
                })
                .await;
            if trusted {
                if let Err(e) = self.env.trust_host(&self.host, self.port, &key) {
                    self.notice(notice_text("remember this host key", &e));
                }
                self.set(GateOutcome::Accepted(key));
            } else {
                self.set(GateOutcome::Declined { changed });
            }
            trusted
        })
    }
}

/// Turns sign-in questions into session prompts.
struct UiPrompter {
    prompts: Arc<Prompts>,
    password: SaveOffer,
    passphrase: SaveOffer,
    /// The "Save" choice on the last credential prompt answered.
    save: bool,
}

impl Prompter for UiPrompter {
    fn username_password(
        &mut self,
        username_hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        Box::pin(async move {
            let answer = self
                .prompts
                .credential(CredentialRequest {
                    kind: CredentialPromptKind::UsernamePassword { username_hint },
                    reason,
                    can_save: self.password.can_save,
                    saving_replaces: self.password.replaces,
                    message: None,
                })
                .await?;
            self.save = answer.save && self.password.can_save;
            Some((answer.username, answer.secret))
        })
    }

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>> {
        Box::pin(async move {
            let answer = self
                .prompts
                .credential(CredentialRequest {
                    kind: CredentialPromptKind::KeyPassphrase { key_name },
                    reason,
                    can_save: self.passphrase.can_save,
                    saving_replaces: self.passphrase.replaces,
                    message: None,
                })
                .await?;
            self.save = answer.save && self.passphrase.can_save;
            Some(answer.secret)
        })
    }

    fn kbd_interactive(
        &mut self,
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        let questions = prompts
            .into_iter()
            .map(|p| KbdQuestion {
                text: p.text,
                echo: p.echo,
            })
            .collect();
        Box::pin(async move { self.prompts.kbd(name, instructions, questions).await })
    }
}

impl<E: SshEnvironment> Driver for SshDriver<E> {
    type Reader = SshReader;
    type Writer = SshWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(SshReader, SshWriter), ConnectError> {
        let target = match self.env.resolve() {
            Ok(target) => {
                self.cached = Some(target.clone());
                target
            }
            Err(e) => match &self.cached {
                Some(target) => target.clone(),
                None => return Err(ConnectError::Internal(e.to_string())),
            },
        };

        let gate = Arc::new(TrustGate {
            env: self.env.clone(),
            prompts: ctx.prompts.clone(),
            host: target.host.clone(),
            port: target.port,
            accepted: self.accepted.clone(),
            outcome: Mutex::new(None),
            notices: Mutex::new(Vec::new()),
        });
        let mut params = ConnectParams::new(target.host.clone(), target.port);
        params.keepalive =
            (target.keepalive_secs > 0).then(|| Duration::from_secs(target.keepalive_secs.into()));
        let connected = connect(&params, gate.clone()).await;
        for message in gate.take_notices() {
            ctx.events.push(SessionEvent::Notice { message });
        }
        let mut conn = match connected {
            Ok(conn) => conn,
            Err(SshError::HostKeyRejected) => {
                return Err(match gate.outcome() {
                    Some(GateOutcome::Declined { changed: true }) => ConnectError::HostKeyChanged,
                    _ => ConnectError::TrustRejected,
                })
            }
            Err(e) => return Err(from_ssh(e)),
        };
        if let Some(GateOutcome::Accepted(key)) = gate.outcome() {
            self.accepted = Some(key);
        }

        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }
        let mut ui = UiPrompter {
            prompts: ctx.prompts.clone(),
            password: target.save_password,
            passphrase: target.save_passphrase,
            save: false,
        };
        let mut silent = NoPrompts;
        let prompter: &mut dyn Prompter = if ctx.reconnect { &mut silent } else { &mut ui };
        let outcome = authenticate(
            &mut conn,
            target.credential.as_ref(),
            self.typed.as_ref(),
            prompter,
        )
        .await
        .map_err(from_ssh)?;
        match outcome {
            AuthOutcome::Success { typed } => {
                if let Some(typed) = typed {
                    if ui.save {
                        if let Err(e) = self.env.save_typed(&typed) {
                            let what = match typed {
                                Typed::Password { .. } => "save the password",
                                Typed::KeyPassphrase(_) => "save the passphrase",
                            };
                            ctx.events.push(SessionEvent::Notice {
                                message: notice_text(what, &e),
                            });
                        }
                    }
                    self.typed = Some(typed);
                }
            }
            AuthOutcome::Failed => return Err(ConnectError::AuthFailed(None)),
            // A reconnect never prompts, so "cancelled" there means it needed to.
            AuthOutcome::Cancelled if ctx.reconnect => return Err(ConnectError::AuthFailed(None)),
            AuthOutcome::Cancelled => return Err(ConnectError::Cancelled),
        }

        let TermSize { cols, rows } = ctx.size;
        let (reader, writer) = conn
            .open_shell(&target.term, cols, rows)
            .await
            .map_err(from_ssh)?;
        if !target.initial_command.is_empty() {
            // As if typed: Enter sends a carriage return.
            let line = format!("{}\r", target.initial_command);
            writer.write(line.as_bytes()).await.map_err(from_ssh)?;
        }
        Ok((SshReader(reader), SshWriter(writer)))
    }
}

pub struct SshReader(ShellReader);

impl Reader for SshReader {
    async fn next(&mut self) -> ReadEvent {
        match self.0.next().await {
            ShellEvent::Data(bytes) => ReadEvent::Data(bytes),
            ShellEvent::Closed { exit_status } => ReadEvent::Exited(exit_status),
            ShellEvent::Lost => ReadEvent::Lost,
        }
    }
}

pub struct SshWriter(ShellWriter);

impl Writer for SshWriter {
    async fn write(&mut self, data: Vec<u8>) {
        // A failed write means the connection is gone; the reader reports it.
        let _ = self.0.write(&data).await;
    }

    async fn resize(&mut self, size: TermSize) {
        let _ = self.0.resize(size.cols, size.rows).await;
    }

    async fn close(&mut self) {
        self.0.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_end_in_one_full_stop() {
        assert_eq!(
            notice_text("save the password", &EnvError::Locked),
            "Halo couldn't save the password: the vault is locked."
        );
        assert_eq!(
            notice_text("x", &EnvError::Other("bad.".into())),
            "Halo couldn't x: bad."
        );
    }

    #[test]
    fn ssh_errors_map_to_connect_errors() {
        assert_eq!(from_ssh(SshError::Dns), network(NetworkKind::Dns));
        assert_eq!(from_ssh(SshError::Lost), network(NetworkKind::Lost));
        assert_eq!(
            from_ssh(SshError::HostKeyRejected),
            ConnectError::TrustRejected
        );
        assert!(!from_ssh(SshError::Protocol("x".into())).is_retryable());
        assert!(from_ssh(SshError::Timeout).is_retryable());
    }
}

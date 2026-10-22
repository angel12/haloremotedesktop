use std::fmt;

use zeroize::Zeroizing;

use crate::client::{BoxFuture, Connection, KbdPrompt, KbdStep};
use crate::keys::{parse_private_key, KeyError};
use crate::{PrivateKey, SshError};

pub type Secret = Zeroizing<String>;

/// A credential from the vault.
#[derive(Clone)]
pub struct SavedCredential {
    /// Shown when asking for the key's passphrase.
    pub name: String,
    pub username: String,
    pub secret: SavedSecret,
}

#[derive(Clone)]
pub enum SavedSecret {
    Password(Secret),
    Key {
        private_key: Secret,
        passphrase: Option<Secret>,
    },
}

impl fmt::Debug for SavedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.secret {
            SavedSecret::Password(_) => "Password(***)",
            SavedSecret::Key { .. } => "Key(***)",
        };
        f.debug_struct("SavedCredential")
            .field("name", &self.name)
            .field("username", &self.username)
            .field("secret", &kind)
            .finish()
    }
}

/// What the user typed into a prompt during a successful sign-in. A session
/// keeps it so reconnects don't ask again, and saves it if the user asked to.
#[derive(Clone, PartialEq, Eq)]
pub enum Typed {
    Password { username: String, password: Secret },
    KeyPassphrase(Secret),
}

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Typed::Password { username, .. } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            Typed::KeyPassphrase(_) => f.write_str("KeyPassphrase(***)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptReason {
    /// Nothing usable was saved.
    Missing,
    /// What was tried was refused.
    Rejected,
}

/// Asks the user. `None` means they cancelled.
pub trait Prompter: Send {
    fn username_password(
        &mut self,
        username_hint: Option<String>,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>>;

    fn key_passphrase(
        &mut self,
        key_name: String,
        reason: PromptReason,
    ) -> BoxFuture<'_, Option<Secret>>;

    fn kbd_interactive(
        &mut self,
        name: String,
        instructions: String,
        prompts: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>>;
}

/// For reconnects: every question is cancelled, so nothing is ever shown.
pub struct NoPrompts;

impl Prompter for NoPrompts {
    fn username_password(
        &mut self,
        _: Option<String>,
        _: PromptReason,
    ) -> BoxFuture<'_, Option<(String, Secret)>> {
        Box::pin(async { None })
    }

    fn key_passphrase(&mut self, _: String, _: PromptReason) -> BoxFuture<'_, Option<Secret>> {
        Box::pin(async { None })
    }

    fn kbd_interactive(
        &mut self,
        _: String,
        _: String,
        _: Vec<KbdPrompt>,
    ) -> BoxFuture<'_, Option<Vec<Secret>>> {
        Box::pin(async { None })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthOutcome {
    /// `typed` is set when the user typed something that worked.
    Success {
        typed: Option<Typed>,
    },
    Failed,
    Cancelled,
}

enum Attempt {
    Password(String, Secret),
    Key(String, Box<PrivateKey>),
}

#[derive(PartialEq, Eq)]
enum Tried {
    Accepted,
    Refused,
    Cancelled,
}

enum KeyLoad {
    Key(Box<PrivateKey>),
    /// Unreadable, or the passphrase was wrong twice: fall back to a password prompt.
    Unusable,
    Cancelled,
}

/// Signs in. Order:
/// 1. `retained` (typed earlier in this session), else `saved`, without asking.
///    An encrypted key without a saved passphrase asks for it (once more if wrong).
/// 2. Otherwise, or if refused: ask for a username and password — `Missing`
///    first if nothing was tried, then at most one `Rejected` retry.
///
/// A password is tried with the `password` method and then keyboard-interactive,
/// answering a lone non-echoing prompt with it. Other questions go to the user.
pub async fn authenticate(
    conn: &mut Connection,
    saved: Option<&SavedCredential>,
    retained: Option<&Typed>,
    prompter: &mut dyn Prompter,
) -> Result<AuthOutcome, SshError> {
    let mut typed: Option<Typed> = None;
    let mut hint = saved.map(|s| s.username.clone());

    let first = match (retained, saved) {
        (Some(Typed::Password { username, password }), _) => {
            hint = Some(username.clone());
            Some(Attempt::Password(username.clone(), password.clone()))
        }
        (_, Some(s)) => match &s.secret {
            SavedSecret::Password(p) => Some(Attempt::Password(s.username.clone(), p.clone())),
            SavedSecret::Key {
                private_key,
                passphrase,
            } => {
                let pass = match retained {
                    Some(Typed::KeyPassphrase(p)) => Some(p.clone()),
                    _ => passphrase.clone(),
                };
                match load_key(private_key, pass, &s.name, prompter, &mut typed).await {
                    KeyLoad::Key(k) => Some(Attempt::Key(s.username.clone(), k)),
                    KeyLoad::Unusable => None,
                    KeyLoad::Cancelled => return Ok(AuthOutcome::Cancelled),
                }
            }
        },
        (_, None) => None,
    };

    let mut reason = PromptReason::Missing;
    if let Some(attempt) = first {
        match try_attempt(conn, attempt, prompter).await? {
            Tried::Accepted => return Ok(AuthOutcome::Success { typed }),
            Tried::Cancelled => return Ok(AuthOutcome::Cancelled),
            Tried::Refused => reason = PromptReason::Rejected,
        }
    } else if saved.is_some() {
        reason = PromptReason::Rejected;
    }

    loop {
        let Some((user, password)) = prompter.username_password(hint.clone(), reason).await else {
            return Ok(AuthOutcome::Cancelled);
        };
        hint = Some(user.clone());
        let attempt = Attempt::Password(user.clone(), password.clone());
        match try_attempt(conn, attempt, prompter).await? {
            Tried::Accepted => {
                return Ok(AuthOutcome::Success {
                    typed: Some(Typed::Password {
                        username: user,
                        password,
                    }),
                })
            }
            Tried::Cancelled => return Ok(AuthOutcome::Cancelled),
            Tried::Refused if reason == PromptReason::Rejected => return Ok(AuthOutcome::Failed),
            Tried::Refused => reason = PromptReason::Rejected,
        }
    }
}

async fn load_key(
    text: &Secret,
    passphrase: Option<Secret>,
    name: &str,
    prompter: &mut dyn Prompter,
    typed: &mut Option<Typed>,
) -> KeyLoad {
    let mut pass = passphrase;
    let mut asked_rejected = false;
    loop {
        match parse_private_key(text, pass.as_deref().map(String::as_str)) {
            Ok(key) => return KeyLoad::Key(Box::new(key)),
            Err(KeyError::Invalid | KeyError::Unsupported(_)) => return KeyLoad::Unusable,
            Err(e) => {
                let reason = if e == KeyError::NeedsPassphrase {
                    PromptReason::Missing
                } else if asked_rejected {
                    return KeyLoad::Unusable;
                } else {
                    asked_rejected = true;
                    PromptReason::Rejected
                };
                match prompter.key_passphrase(name.to_owned(), reason).await {
                    None => return KeyLoad::Cancelled,
                    Some(p) => {
                        *typed = Some(Typed::KeyPassphrase(p.clone()));
                        pass = Some(p);
                    }
                }
            }
        }
    }
}

async fn try_attempt(
    conn: &mut Connection,
    attempt: Attempt,
    prompter: &mut dyn Prompter,
) -> Result<Tried, SshError> {
    let (user, password) = match attempt {
        Attempt::Key(user, key) => {
            return Ok(if conn.auth_key(&user, *key).await? {
                Tried::Accepted
            } else {
                Tried::Refused
            })
        }
        Attempt::Password(user, password) => (user, password),
    };
    if conn.auth_password(&user, &password).await? {
        return Ok(Tried::Accepted);
    }
    let mut password_sent = false;
    let mut step = conn.kbd_start(&user).await?;
    loop {
        step = match step {
            KbdStep::Success => return Ok(Tried::Accepted),
            KbdStep::Failure => return Ok(Tried::Refused),
            KbdStep::Questions { prompts, .. } if prompts.is_empty() => {
                conn.kbd_respond(Vec::new()).await?
            }
            KbdStep::Questions { prompts, .. } if prompts.len() == 1 && !prompts[0].echo => {
                // Asked again for the lone password: it was wrong.
                if password_sent {
                    return Ok(Tried::Refused);
                }
                password_sent = true;
                conn.kbd_respond(vec![password.to_string()]).await?
            }
            KbdStep::Questions {
                name,
                instructions,
                prompts,
            } => {
                let count = prompts.len();
                match prompter.kbd_interactive(name, instructions, prompts).await {
                    None => return Ok(Tried::Cancelled),
                    Some(answers) if answers.len() == count => {
                        conn.kbd_respond(answers.iter().map(|a| a.to_string()).collect())
                            .await?
                    }
                    Some(_) => return Ok(Tried::Refused),
                }
            }
        };
    }
}

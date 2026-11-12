//! Members ▸ History and Account Activity (spec 2026-11-11 §8.1, §8.2).
//!
//! **History** reads a vault's verified member list
//! ([`crate::VaultMembers::history`]) in plain English, newest first, with
//! the time each entry's signer claimed. People are named by the usernames
//! this device pinned (verification fills them from the server), else by
//! the first eight hex digits of their id. An entry the recovery signer
//! signed is "Admin recovery".
//!
//! **Account Activity** is the server's `GET /me/activity`, the account's
//! own audit events (sign-ins, passphrase and Recovery Key changes, ...),
//! passed through page by page ([`crate::ServerAccount::account_activity`]).

use halo_vault_log::{EntryBody, LogEntry, Role, Scope, RECOVERY_SIGNER};
use uuid::Uuid;

use crate::error::HaloError;
use crate::server_account::ServerAccount;

/// What an entry of the member list did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum HistoryKind {
    /// The vault was created.
    Created,
    /// Someone was added.
    Added,
    /// A member's role or credentials changed.
    Changed,
    /// A Manager removed someone.
    Removed,
    /// A member left.
    Left,
    /// The vault's keys were rotated.
    KeysRotated,
    /// A directory group rule was added.
    RuleAdded,
    /// A directory group rule was removed.
    RuleRemoved,
    /// Admin recovery was turned on (or moved to a new recovery key).
    RecoveryOn,
    /// Admin recovery was turned off.
    RecoveryOff,
    /// A member was given new keys after a reset.
    KeysReset,
}

/// One entry of Members ▸ History.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryItem {
    /// The entry's position in the member list (0 is the creation).
    pub seq: u64,
    /// When the signer says it happened (Unix seconds).
    pub time: i64,
    /// The plain-English line, e.g. "ada added bob as Editor (3 credentials)".
    pub text: String,
    pub kind: HistoryKind,
}

/// One line of Account Activity.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ActivityItem {
    /// Unix seconds.
    pub time: i64,
    /// A short English summary from the server, e.g. "Signed in".
    pub text: String,
    /// The device it came from, when known.
    pub device_name: Option<String>,
    /// The address it came from, when known (only for your own actions).
    pub ip: Option<String>,
}

/// A page of Account Activity, newest first.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ActivityPage {
    pub items: Vec<ActivityItem>,
    /// Pass as `before` for the next (older) page; `None` on the last one.
    pub next: Option<u64>,
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Viewer => "Viewer",
        Role::Editor => "Editor",
        Role::Manager => "Manager",
    }
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::All => "All credentials".to_owned(),
        Scope::None => "no credentials".to_owned(),
        Scope::Selected(ids) if ids.len() == 1 => "1 credential".to_owned(),
        Scope::Selected(ids) => format!("{} credentials", ids.len()),
    }
}

/// `log` (verified, oldest first) as History items, newest first. `name`
/// gives a user's username when known.
pub(crate) fn history_of(
    log: &[LogEntry],
    name: &dyn Fn(Uuid) -> Option<String>,
) -> Vec<HistoryItem> {
    let who = |user: Uuid| name(user).unwrap_or_else(|| user.simple().to_string()[..8].to_owned());
    log.iter()
        .rev()
        .map(|entry| {
            let by = who(entry.signer());
            let (kind, text) = match entry.body() {
                EntryBody::Genesis { .. } => {
                    (HistoryKind::Created, format!("{by} created the vault"))
                }
                EntryBody::Add {
                    user, role, scope, ..
                } => (
                    HistoryKind::Added,
                    format!(
                        "{by} added {} as {} ({})",
                        who(*user),
                        role_name(*role),
                        scope_text(scope)
                    ),
                ),
                EntryBody::Change {
                    user, role, scope, ..
                } => (
                    HistoryKind::Changed,
                    format!(
                        "{by} changed {} to {} ({})",
                        who(*user),
                        role_name(*role),
                        scope_text(scope)
                    ),
                ),
                EntryBody::Remove { user } if *user == entry.signer() => {
                    (HistoryKind::Left, format!("{by} left"))
                }
                EntryBody::Remove { user } => {
                    (HistoryKind::Removed, format!("{by} removed {}", who(*user)))
                }
                EntryBody::Rotate { .. } => (HistoryKind::KeysRotated, "Keys rotated".to_owned()),
                EntryBody::RuleAdd { rule } => (
                    HistoryKind::RuleAdded,
                    format!("{by} added the group rule {}", rule.group_name),
                ),
                EntryBody::RuleRemove { .. } => (
                    HistoryKind::RuleRemoved,
                    format!("{by} removed a group rule"),
                ),
                EntryBody::RecoveryOn { .. } => {
                    (HistoryKind::RecoveryOn, format!("{by} turned recovery on"))
                }
                EntryBody::RecoveryOff => (
                    HistoryKind::RecoveryOff,
                    format!("{by} turned recovery off"),
                ),
                EntryBody::Recover { user, .. } if entry.signer() == RECOVERY_SIGNER => (
                    HistoryKind::KeysReset,
                    format!("Admin recovery gave {} new keys", who(*user)),
                ),
                EntryBody::Recover { user, .. } => (
                    HistoryKind::KeysReset,
                    format!("{by} gave {} new keys", who(*user)),
                ),
            };
            HistoryItem {
                seq: entry.seq(),
                time: entry.unsigned().time,
                text,
                kind,
            }
        })
        .collect()
}

/// [`ServerAccount::account_activity`]: `GET /me/activity`, the summaries
/// as they are; `next` is the page's last seq when there is more.
pub(crate) fn activity(
    account: &ServerAccount,
    before: Option<u64>,
) -> Result<ActivityPage, HaloError> {
    let page = account.call(|api, access| async move { api.activity(&access, before).await })?;
    let next = if page.more {
        page.events.last().map(|e| e.seq)
    } else {
        None
    };
    Ok(ActivityPage {
        items: page
            .events
            .into_iter()
            .map(|e| ActivityItem {
                time: e.time,
                text: e.summary,
                device_name: e.device_name,
                ip: e.ip,
            })
            .collect(),
        next,
    })
}

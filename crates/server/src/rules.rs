//! Group rules and pending grants (spec §5).
//!
//! The server mirrors each vault's live rules in `vault_rules` (maintained
//! where `rule_add` / `rule_remove` entries are appended) and caches every
//! directory user's groups in `user_groups`. [`recompute`] turns those into
//! the vault's pending grants and applies the cut-offs of §5.5, from the
//! database alone (R6): it never asks the directory.
//!
//! What counts as the truth for a member:
//! - whether they are **rule-managed**, and the role and scope the log
//!   vouches for, come from the replayed log (the signed state);
//! - whether they are departed, and why, come from the grant row
//!   (`admin_removed_at`, `removed_reason`).
//!
//! The cases for a vault, per user matching a live (not admin-removed) rule,
//! with `result` = [`rule_result`] of the rules they match:
//! - not a member: a pending `add` if the user is a directory user, enabled
//!   and has a key pair;
//! - a manual member: never touched;
//! - a rule-managed member whose `result` is the log's role and scope:
//!   nothing;
//! - one whose scope narrows (R5): departed with reason `directory`,
//!   `rotation_due` set, and a pending grant for the narrower result;
//! - one whose role alone narrows (R5): `grants.role` is set to the
//!   narrower role at once (the server enforces it) and a pending `change`
//!   waits for a Manager's app; when the result is no longer narrower the
//!   grant role is restored to the log's;
//! - otherwise a pending `change`.
//!
//! A user a Manager removed by hand (or who left) stays out, with no pending
//! grant, while they still match a rule (`rule_exclusions`); the exclusion
//! ends when they match none, or when a Manager adds them by hand.
//!
//! A rule-managed member matching no live rule is departed (reason
//! `directory`, `rotation_due`). A member who is already departed for the
//! directory's reason and still matches gets the pending grant that follows
//! the rotation which removes them; one an administrator removed gets none.
//! Users without a key pair, disabled users and local users never get a
//! pending grant (a disabled directory user who already is a member stays
//! one until they match no rule, §5.5).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use halo_server_api::{AccountSource, RemovedReason};
use halo_vault_log::{self as vlog, rule_result, LogEntry, LogState, Rule};
use rusqlite::Connection;
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::store::{self, MemberRow, PendingGrantRow};
use crate::{AppState, StoreError};

/// What [`recompute`] changed in one vault.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecomputeEffect {
    /// Pending grants outstanding in the vault afterwards.
    pub pending: usize,
    /// Rule-managed members cut off in this recompute (§5.5).
    pub departed: Vec<Uuid>,
    /// Members whose role alone was narrowed in this recompute.
    pub role_narrowed: Vec<Uuid>,
    /// The pending set differs from before.
    pub pending_changed: bool,
    /// For the pokes after commit, filled only when there is something to
    /// announce: the users with live access afterwards...
    pub members: Vec<Uuid>,
    /// ...and the live Managers among them.
    pub managers: Vec<Uuid>,
}

impl RecomputeEffect {
    fn announces(&self) -> bool {
        !self.departed.is_empty()
            || !self.role_narrowed.is_empty()
            || (self.pending_changed && self.pending > 0)
    }

    /// Tells the streams what changed, after the transaction committed:
    /// `vault_gone` to the departed, `members_changed` to the members when
    /// someone departed or was narrowed (and `members_poke`), and
    /// `{ pending_grants }` to the Managers when the pending set changed and
    /// isn't empty.
    pub fn announce(&self, state: &AppState, vault_id: Uuid, members_poke: bool) {
        if !self.departed.is_empty() {
            state.vault_gone(vault_id, &self.departed);
        }
        if members_poke && (!self.departed.is_empty() || !self.role_narrowed.is_empty()) {
            state.members_changed(vault_id, &self.members);
        }
        if self.pending_changed && self.pending > 0 {
            state.pending_grants_changed(vault_id, &self.managers);
        }
    }
}

/// What [`recompute_all`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncRulesEffect {
    /// Pending grants outstanding across all vaults afterwards.
    pub pending: u32,
    /// Rule-managed members cut off (§5.5).
    pub removed: u32,
    /// Per vault that has something to announce.
    pub vaults: Vec<(Uuid, RecomputeEffect)>,
}

impl SyncRulesEffect {
    /// Sends every vault's pokes (see [`RecomputeEffect::announce`]).
    pub fn announce(&self, state: &AppState) {
        for (vault, effect) in &self.vaults {
            effect.announce(state, *vault, true);
        }
    }
}

/// Recomputes every vault with rules, pending grants or rule-managed
/// members, in the caller's write transaction. Called by the directory sync
/// after every user was applied, and after a directory user's sign-in; the
/// caller announces the effect after the commit.
pub fn recompute_all(conn: &Connection, now: i64) -> Result<SyncRulesEffect, StoreError> {
    let mut all = SyncRulesEffect::default();
    for vault in store::vaults_with_rule_activity(conn)? {
        let effect = recompute(conn, vault, now)?;
        all.pending = all
            .pending
            .saturating_add(u32::try_from(effect.pending).unwrap_or(u32::MAX));
        all.removed = all
            .removed
            .saturating_add(u32::try_from(effect.departed.len()).unwrap_or(u32::MAX));
        if effect.announces() {
            all.vaults.push((vault, effect));
        }
    }
    Ok(all)
}

/// A server admin deletes a rule: it stops producing pending grants, its
/// rule-managed members are cut off (§5.5) and the Managers learn of it.
/// Returns false if the vault has no such live rule.
pub async fn admin_delete_rule(
    state: &AppState,
    actor: &AuditActor,
    vault_id: Uuid,
    rule_id: Uuid,
) -> Result<bool, StoreError> {
    let (now, actor) = (state.now(), actor.clone());
    let done = state
        .db()
        .run(move |conn| -> Result<_, StoreError> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if !store::admin_remove_rule(&tx, vault_id, rule_id, now)? {
                return Ok(None);
            }
            let effect = recompute(&tx, vault_id, now)?;
            let event = AuditEvent::new(actor, audit::admin::RULE_DELETED_BY_ADMIN)
                .target_vault(vault_id)
                .detail("rule_id", rule_id.to_string());
            store::audit::append(&tx, &event, now)?;
            tx.commit()?;
            Ok(Some(effect))
        })
        .await?;
    match done {
        Some(effect) => {
            state.audit_written();
            effect.announce(state, vault_id, true);
            Ok(true)
        }
        None => Ok(false),
    }
}

fn replay(conn: &Connection, vault_id: Uuid) -> Result<Option<LogState>, StoreError> {
    let entries: Vec<LogEntry> = store::load_log(conn, vault_id)?
        .iter()
        .map(|bytes| LogEntry::from_bytes(bytes))
        .collect::<Result<_, _>>()
        .map_err(|err| {
            tracing::error!("stored log of {vault_id} doesn't decode: {err}");
            StoreError::Corrupt("membership log")
        })?;
    if entries.is_empty() {
        return Ok(None);
    }
    vlog::replay(vault_id, &entries).map(Some).map_err(|err| {
        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
        StoreError::Corrupt("membership log")
    })
}

fn api_role(role: vlog::Role) -> halo_server_api::Role {
    match role {
        vlog::Role::Viewer => halo_server_api::Role::Viewer,
        vlog::Role::Editor => halo_server_api::Role::Editor,
        vlog::Role::Manager => halo_server_api::Role::Manager,
    }
}

/// Whether the user may be given a pending grant: a directory user, enabled,
/// with a key pair.
fn eligible(conn: &Connection, user: Uuid) -> Result<bool, StoreError> {
    let Some(account) = store::get_user(conn, user)? else {
        return Ok(false);
    };
    Ok(account.source == AccountSource::Ldap
        && !account.disabled
        && store::get_key_pair(conn, user)?.is_some())
}

/// Whether an `add` or `change` with `via_rules` giving `user` this role and
/// scope is what the server's own computation says: the user is a directory
/// user, enabled, with a key pair, not excluded, and the live rules their
/// groups match have exactly this [`rule_result`], and `via` names exactly
/// those rules (the ids the pending grant lists).
pub fn fulfilment_allowed(
    conn: &Connection,
    vault_id: Uuid,
    user: Uuid,
    role: vlog::Role,
    scope: &vlog::Scope,
    via: &[Uuid],
) -> Result<bool, StoreError> {
    if !eligible(conn, user)? || store::exclusions(conn, vault_id)?.contains(&user) {
        return Ok(false);
    }
    let groups = store::user_groups(conn, user)?;
    let rules: Vec<Rule> = store::vault_rules(conn, vault_id)?
        .into_iter()
        .filter(|r| r.admin_removed_at.is_none() && groups.contains(&r.group_dn))
        .map(|r| Rule {
            id: r.rule_id,
            group_dn: r.group_dn,
            group_name: r.group_name,
            role: r.role,
            scope: r.scope,
        })
        .collect();
    let mut ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
    ids.sort_unstable();
    let mut named = via.to_vec();
    named.sort_unstable();
    Ok(ids == named && rule_result(&rules).is_some_and(|(r, s)| r == role && s == *scope))
}

/// Recomputes the vault's pending grants and applies §5.5 (see the module
/// docs), in the caller's write transaction. Replaces the vault's pending
/// set and appends `pending_grant.created` (actor `system`) for each new
/// one; the caller calls `state.audit_written()` after its commit. A vault
/// without a log (or deleted) is left alone.
pub fn recompute(
    conn: &Connection,
    vault_id: Uuid,
    now: i64,
) -> Result<RecomputeEffect, StoreError> {
    let mut effect = RecomputeEffect::default();
    let Some(_vault) = store::get_vault(conn, vault_id)?.filter(|v| v.deleted_at.is_none()) else {
        return Ok(effect);
    };
    let Some(state) = replay(conn, vault_id)? else {
        return Ok(effect);
    };
    let all_rules = store::vault_rules(conn, vault_id)?;
    // No rule activity at all: nothing to compute, announce or replay.
    if all_rules.is_empty()
        && store::pending_grants(conn, vault_id)?.is_empty()
        && store::exclusions(conn, vault_id)?.is_empty()
        && !state.members.values().any(|m| m.rule_managed())
    {
        return Ok(effect);
    }
    let rules: Vec<Rule> = all_rules
        .into_iter()
        .filter(|r| r.admin_removed_at.is_none())
        .map(|r| Rule {
            id: r.rule_id,
            group_dn: r.group_dn,
            group_name: r.group_name,
            role: r.role,
            scope: r.scope,
        })
        .collect();
    let mut matched: BTreeMap<Uuid, Vec<&Rule>> = BTreeMap::new();
    for rule in &rules {
        for user in store::users_in_group(conn, &rule.group_dn)? {
            matched.entry(user).or_default().push(rule);
        }
    }
    // A manual removal sticks while the user still matches a rule; once they
    // match none, the exclusion is lifted so leaving and re-joining the
    // group offers them again.
    let mut excluded: BTreeSet<Uuid> = BTreeSet::new();
    for user in store::exclusions(conn, vault_id)? {
        if matched.contains_key(&user) {
            excluded.insert(user);
        } else {
            store::delete_exclusion(conn, vault_id, user)?;
        }
    }
    let grants: HashMap<Uuid, MemberRow> = store::list_members(conn, vault_id)?
        .into_iter()
        .map(|m| (m.user_id, m))
        .collect();

    let mut subjects: BTreeSet<Uuid> = matched.keys().copied().collect();
    subjects.extend(
        state
            .members
            .iter()
            .filter(|(_, m)| m.rule_managed())
            .map(|(user, _)| *user),
    );

    let mut pending: Vec<PendingGrantRow> = Vec::new();
    for user in subjects {
        let rules_of = matched.get(&user).map_or(&[][..], |r| &r[..]);
        let result = rule_result(rules_of.iter().copied());
        let mut rule_ids: Vec<Uuid> = rules_of.iter().map(|r| r.id).collect();
        rule_ids.sort_unstable();
        let mut want_pending = |conn: &Connection| -> Result<(), StoreError> {
            if let Some((role, scope)) = &result {
                if eligible(conn, user)? {
                    pending.push(PendingGrantRow {
                        user_id: user,
                        role: *role,
                        scope: scope.clone(),
                        rule_ids: rule_ids.clone(),
                        created_at: now,
                    });
                }
            }
            Ok(())
        };
        let Some(member) = state.members.get(&user) else {
            if !excluded.contains(&user) {
                want_pending(conn)?;
            }
            continue;
        };
        if !member.rule_managed() {
            continue;
        }
        let Some(grant) = grants.get(&user) else {
            // Their user was deleted: the log awaits a `remove`.
            continue;
        };
        if grant.admin_removed {
            if grant.removed_reason == Some(RemovedReason::Directory) {
                want_pending(conn)?;
            }
            continue;
        }
        let depart = |effect: &mut RecomputeEffect| -> Result<(), StoreError> {
            if store::mark_departed(conn, vault_id, user, RemovedReason::Directory, now)? {
                store::delete_overlays(conn, vault_id, user)?;
                store::set_rotation_due(conn, vault_id, now)?;
                effect.departed.push(user);
            }
            Ok(())
        };
        match &result {
            None => depart(&mut effect)?,
            Some((_, scope)) if member.scope.narrowed_by(scope) => {
                depart(&mut effect)?;
                want_pending(conn)?;
            }
            Some((role, scope)) => {
                let effective = api_role((*role).min(member.role));
                if effective != grant.role {
                    store::set_grant_role(conn, vault_id, user, effective)?;
                    if effective != api_role(member.role) {
                        effect.role_narrowed.push(user);
                    }
                }
                if *role != member.role || *scope != member.scope {
                    want_pending(conn)?;
                }
            }
        }
    }

    pending.sort_by_key(|p| p.user_id);
    let before = store::pending_grants(conn, vault_id)?;
    let same = |a: &PendingGrantRow, b: &PendingGrantRow| {
        (a.user_id, a.role, &a.scope, &a.rule_ids) == (b.user_id, b.role, &b.scope, &b.rule_ids)
    };
    for row in &mut pending {
        if let Some(old) = before.iter().find(|old| same(old, row)) {
            row.created_at = old.created_at;
        }
    }
    effect.pending_changed =
        before.len() != pending.len() || !pending.iter().all(|p| before.iter().any(|o| same(o, p)));
    if effect.pending_changed {
        // A pending grant that differs from every earlier one is new (spec
        // §6.2); the ones that carried over keep their rows and say nothing.
        for row in pending
            .iter()
            .filter(|p| !before.iter().any(|o| same(o, p)))
        {
            let name = store::get_user(conn, row.user_id)?.map(|u| u.username);
            let event = AuditEvent::new(
                AuditActor::system(),
                audit::directory::PENDING_GRANT_CREATED,
            )
            .target("user", Some(row.user_id), name)
            .vault(vault_id)
            .detail("role", audit::role_name(row.role))
            .detail("scope", audit::scope_summary(&row.scope))
            .detail("via_rules", row.rule_ids.len());
            store::audit::append(conn, &event, now)?;
        }
        store::replace_pending_grants(conn, vault_id, &pending)?;
    }
    effect.pending = pending.len();

    if effect.announces() {
        let live = store::list_members(conn, vault_id)?;
        effect.members = live
            .iter()
            .filter(|m| !m.admin_removed)
            .map(|m| m.user_id)
            .collect();
        effect.managers = live
            .iter()
            .filter(|m| !m.admin_removed && m.role == halo_server_api::Role::Manager)
            .map(|m| m.user_id)
            .collect();
    }
    Ok(effect)
}

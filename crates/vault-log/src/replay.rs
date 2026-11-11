//! Replaying the membership log (spec §4.3, and the admin-recovery rules of
//! the recovery spec §4.2): the rules that decide whether an entry may follow
//! the log so far, the state they build, and checkpoint checks against a
//! remembered head.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::types::{
    rule_result, CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope,
};
use crate::{
    EntryBody, Hash, LogEntry, LogError, UnsignedEntry, GENESIS_PREV_HASH, RECOVERY_SIGNER,
};

/// One member as the log has left them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The keys pinned when the member was added.
    pub keys: PublicKeys,
    /// Their role.
    pub role: Role,
    /// Their credential scope.
    pub scope: Scope,
    /// Commitments to the credential keys they hold, strictly ascending by id.
    pub ck_commits: Vec<CkCommitment>,
    /// The rules that grant the membership, from the member's latest `add` or
    /// `change`; empty for a manual membership. A later `rule_remove` leaves
    /// these ids (and the membership) as they are: the member keeps citing a
    /// dead rule until a `change` or `remove` replaces the membership, which
    /// the server arranges when the user no longer matches a live rule.
    pub via_rules: Vec<Uuid>,
}

impl Member {
    /// Whether the membership is kept by group rules (`via_rules` is not empty).
    pub fn rule_managed(&self) -> bool {
        !self.via_rules.is_empty()
    }
}

/// The vault's membership and key commitments after some prefix of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogState {
    /// The vault.
    pub vault_id: Uuid,
    /// The creating user.
    pub creator: Uuid,
    /// Current members by user id.
    pub members: BTreeMap<Uuid, Member>,
    /// The live group rules by id.
    pub rules: BTreeMap<Uuid, Rule>,
    /// Every rule id the log has ever used, removed ones included.
    used_rule_ids: BTreeSet<Uuid>,
    /// Id of the current vault key.
    pub key_id: u32,
    /// Commitment to the current vault key.
    pub vk_commit: Commitment,
    /// Id of the current credential-access key.
    pub cak_key_id: u32,
    /// Commitment to the current credential-access key.
    pub cak_commit: Commitment,
    /// Sequence number of the last applied entry.
    pub head_seq: u64,
    /// Hash of the last applied entry.
    pub head_hash: Hash,
    /// The recovery key while admin recovery is on.
    pub recovery: Option<PublicKeys>,
    /// Whether the log ever held a `recovery_on` or `recovery_off`.
    pub recovery_ever_set: bool,
}

/// A remembered log head: the entry at `seq` has hash `hash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// Sequence number of the entry.
    pub seq: u64,
    /// Hash of the entry.
    pub hash: Hash,
}

/// What a validated entry does to the state; applying it cannot fail.
enum Effect<'a> {
    Add(Uuid, Member),
    Change(Uuid, Role, &'a Scope, &'a [CkCommitment], &'a [Uuid]),
    RuleAdd(&'a Rule),
    RuleRemove(Uuid),
    Remove(Uuid),
    Rotate {
        key_id: u32,
        vk_commit: Commitment,
        cak_key_id: u32,
        cak_commit: Commitment,
        members: &'a [MemberCks],
    },
    RecoveryOn(PublicKeys),
    RecoveryOff,
    Recover(Uuid, PublicKeys),
}

impl LogState {
    /// Builds the state from a genesis entry, checking the genesis rules: a
    /// Genesis body, seq 0, zero previous hash, signed by the creator, whose
    /// key is in the body, not the nil id (reserved for the recovery signer).
    /// The creator becomes a Manager with scope All.
    pub fn from_genesis(entry: &LogEntry) -> Result<LogState, LogError> {
        let EntryBody::Genesis {
            creator,
            keys,
            key_id,
            vk_commit,
            cak_key_id,
            cak_commit,
        } = entry.body()
        else {
            return Err(LogError::NotGenesis);
        };
        let u = entry.unsigned();
        if u.seq != 0 {
            return Err(LogError::BadSequence);
        }
        if u.prev_hash != GENESIS_PREV_HASH {
            return Err(LogError::BadPrevHash);
        }
        if *creator == RECOVERY_SIGNER {
            return Err(LogError::ReservedId);
        }
        if u.signer != *creator {
            return Err(LogError::NotAuthorized);
        }
        entry.verify_signature(&keys.ed25519)?;
        let creator_member = Member {
            keys: *keys,
            role: Role::Manager,
            scope: Scope::All,
            ck_commits: Vec::new(),
            via_rules: Vec::new(),
        };
        Ok(LogState {
            vault_id: u.vault_id,
            creator: *creator,
            members: BTreeMap::from([(*creator, creator_member)]),
            rules: BTreeMap::new(),
            used_rule_ids: BTreeSet::new(),
            key_id: *key_id,
            vk_commit: *vk_commit,
            cak_key_id: *cak_key_id,
            cak_commit: *cak_commit,
            head_seq: 0,
            head_hash: entry.hash(),
            recovery: None,
            recovery_ever_set: false,
        })
    }

    /// Checks every rule for the next entry and applies it. On error the
    /// state is unchanged.
    pub fn apply(&mut self, entry: &LogEntry) -> Result<(), LogError> {
        let effect = self.validate(entry)?;
        match effect {
            Effect::Add(user, member) => {
                self.members.insert(user, member);
            }
            Effect::RuleAdd(rule) => {
                self.used_rule_ids.insert(rule.id);
                self.rules.insert(rule.id, rule.clone());
            }
            Effect::RuleRemove(id) => {
                self.rules.remove(&id);
            }
            Effect::Change(user, role, scope, ck_commits, via_rules) => {
                if let Some(m) = self.members.get_mut(&user) {
                    m.role = role;
                    m.scope = scope.clone();
                    m.ck_commits = ck_commits.to_vec();
                    m.via_rules = via_rules.to_vec();
                }
            }
            Effect::Remove(user) => {
                self.members.remove(&user);
            }
            Effect::Rotate {
                key_id,
                vk_commit,
                cak_key_id,
                cak_commit,
                members,
            } => {
                self.key_id = key_id;
                self.vk_commit = vk_commit;
                self.cak_key_id = cak_key_id;
                self.cak_commit = cak_commit;
                for listed in members {
                    if let Some(m) = self.members.get_mut(&listed.user) {
                        m.ck_commits = listed.ck_commits.clone();
                    }
                }
            }
            Effect::RecoveryOn(keys) => {
                self.recovery = Some(keys);
                self.recovery_ever_set = true;
            }
            Effect::RecoveryOff => {
                self.recovery = None;
                self.recovery_ever_set = true;
            }
            Effect::Recover(user, keys) => {
                if let Some(m) = self.members.get_mut(&user) {
                    m.keys = keys;
                }
            }
        }
        self.head_seq = entry.seq();
        self.head_hash = entry.hash();
        Ok(())
    }

    /// Checks every rule without changing the state.
    fn validate<'a>(&self, entry: &'a LogEntry) -> Result<Effect<'a>, LogError> {
        let u = entry.unsigned();
        if u.vault_id != self.vault_id {
            return Err(LogError::WrongVault);
        }
        if self.head_seq.checked_add(1) != Some(u.seq) {
            return Err(LogError::BadSequence);
        }
        if u.prev_hash != self.head_hash {
            return Err(LogError::BadPrevHash);
        }
        if matches!(u.body, EntryBody::Genesis { .. }) {
            return Err(LogError::NotGenesis);
        }

        if u.signer == RECOVERY_SIGNER {
            // The recovery signer may sign only `recover`, only while recovery
            // is on, and verifies against the logged recovery key. The nil id
            // is never looked up in `members`.
            if !matches!(u.body, EntryBody::Recover { .. }) {
                return Err(LogError::NotAuthorized);
            }
            let recovery = self.recovery.as_ref().ok_or(LogError::RecoveryNotOn)?;
            entry.verify_signature(&recovery.ed25519)?;
        } else {
            let signer = self.members.get(&u.signer).ok_or(LogError::NotAuthorized)?;
            let leaving = matches!(&u.body, EntryBody::Remove { user } if *user == u.signer);
            if signer.role != Role::Manager && !leaving {
                return Err(LogError::NotAuthorized);
            }
            entry.verify_signature(&signer.keys.ed25519)?;
        }

        match &u.body {
            EntryBody::Genesis { .. } => Err(LogError::NotGenesis),
            EntryBody::Add {
                user,
                keys,
                role,
                scope,
                ck_commits,
                via_rules,
            } => {
                if *user == RECOVERY_SIGNER {
                    return Err(LogError::ReservedId);
                }
                if self.members.contains_key(user) {
                    return Err(LogError::AlreadyMember);
                }
                check_manager_scope(*role, scope)?;
                self.check_via_rules(via_rules, *role, scope)?;
                Ok(Effect::Add(
                    *user,
                    Member {
                        keys: *keys,
                        role: *role,
                        scope: scope.clone(),
                        ck_commits: ck_commits.clone(),
                        via_rules: via_rules.clone(),
                    },
                ))
            }
            EntryBody::Change {
                user,
                role,
                scope,
                ck_commits,
                via_rules,
            } => {
                if !self.members.contains_key(user) {
                    return Err(LogError::UnknownMember);
                }
                check_manager_scope(*role, scope)?;
                self.check_via_rules(via_rules, *role, scope)?;
                if *role != Role::Manager && self.is_last_manager(*user) {
                    return Err(LogError::NoManager);
                }
                Ok(Effect::Change(*user, *role, scope, ck_commits, via_rules))
            }
            EntryBody::RuleAdd { rule } => {
                if self.used_rule_ids.contains(&rule.id) {
                    return Err(LogError::RuleIdReused);
                }
                if rule.role == Role::Manager {
                    return Err(LogError::RuleRoleNotAllowed);
                }
                Ok(Effect::RuleAdd(rule))
            }
            EntryBody::RuleRemove { rule_id } => {
                if !self.rules.contains_key(rule_id) {
                    return Err(LogError::UnknownRule);
                }
                Ok(Effect::RuleRemove(*rule_id))
            }
            EntryBody::Remove { user } => {
                if !self.members.contains_key(user) {
                    return Err(LogError::UnknownMember);
                }
                if self.is_last_manager(*user) {
                    return Err(LogError::NoManager);
                }
                Ok(Effect::Remove(*user))
            }
            EntryBody::RecoveryOn { keys } => {
                if self.recovery.as_ref() == Some(keys) {
                    return Err(LogError::RecoveryKeyUnchanged);
                }
                Ok(Effect::RecoveryOn(*keys))
            }
            EntryBody::RecoveryOff => {
                if self.recovery.is_none() {
                    return Err(LogError::RecoveryNotOn);
                }
                Ok(Effect::RecoveryOff)
            }
            EntryBody::Recover { user, keys } => {
                let member = self.members.get(user).ok_or(LogError::UnknownMember)?;
                if *user == u.signer {
                    return Err(LogError::NotAuthorized);
                }
                if member.keys == *keys {
                    return Err(LogError::KeysUnchanged);
                }
                Ok(Effect::Recover(*user, *keys))
            }
            EntryBody::Rotate {
                key_id,
                vk_commit,
                cak_key_id,
                cak_commit,
                members,
            } => {
                if self.key_id.checked_add(1) != Some(*key_id)
                    || self.cak_key_id.checked_add(1) != Some(*cak_key_id)
                {
                    return Err(LogError::BadKeyId);
                }
                self.check_rotation_members(members)?;
                Ok(Effect::Rotate {
                    key_id: *key_id,
                    vk_commit: *vk_commit,
                    cak_key_id: *cak_key_id,
                    cak_commit: *cak_commit,
                    members,
                })
            }
        }
    }

    /// Every cited rule is live, and the role and scope are the strongest
    /// result of exactly those rules. Nothing to check for a manual entry.
    fn check_via_rules(
        &self,
        via_rules: &[Uuid],
        role: Role,
        scope: &Scope,
    ) -> Result<(), LogError> {
        if via_rules.is_empty() {
            return Ok(());
        }
        let rules = via_rules
            .iter()
            .map(|id| self.rules.get(id).ok_or(LogError::UnknownRule))
            .collect::<Result<Vec<_>, _>>()?;
        match rule_result(rules) {
            Some((r, s)) if r == role && s == *scope => Ok(()),
            _ => Err(LogError::RuleMismatch),
        }
    }

    /// The listed members must be exactly the members with a Selected scope,
    /// each with commitments for exactly their scope's credentials. Only the
    /// ids can be checked here: the log never sees keys, so a member's app
    /// checks each commitment's value against the credential key it unseals.
    fn check_rotation_members(&self, listed: &[MemberCks]) -> Result<(), LogError> {
        let selected: Vec<(&Uuid, &Vec<Uuid>)> = self
            .members
            .iter()
            .filter_map(|(user, m)| match &m.scope {
                Scope::Selected(ids) => Some((user, ids)),
                _ => None,
            })
            .collect();
        if selected.len() != listed.len() {
            return Err(LogError::BadCommitments);
        }
        for ((user, ids), entry) in selected.into_iter().zip(listed) {
            let same_ids = entry.ck_commits.len() == ids.len()
                && entry
                    .ck_commits
                    .iter()
                    .zip(ids)
                    .all(|(c, id)| c.credential_id == *id);
            if entry.user != *user || !same_ids {
                return Err(LogError::BadCommitments);
            }
        }
        Ok(())
    }

    /// Whether `user` is the only Manager.
    fn is_last_manager(&self, user: Uuid) -> bool {
        self.is_manager(user)
            && self
                .members
                .iter()
                .all(|(id, m)| *id == user || m.role != Role::Manager)
    }

    /// The member `user`, if they are one.
    pub fn member(&self, user: Uuid) -> Option<&Member> {
        self.members.get(&user)
    }

    /// Whether `user` is a member with the Manager role.
    pub fn is_manager(&self, user: Uuid) -> bool {
        self.member(user).is_some_and(|m| m.role == Role::Manager)
    }

    /// The checkpoint for the current head.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            seq: self.head_seq,
            hash: self.head_hash,
        }
    }

    /// An unsigned entry that would follow the head: this vault, seq
    /// `head_seq + 1`, `prev_hash` the head hash. A replayed head is always
    /// below `u64::MAX` (`apply` refuses to overflow), so the add saturates
    /// only for a state built by hand, whose entry `apply` then refuses.
    pub fn next_entry(&self, signer: Uuid, time: i64, body: EntryBody) -> UnsignedEntry {
        UnsignedEntry {
            vault_id: self.vault_id,
            seq: self.head_seq.saturating_add(1),
            prev_hash: self.head_hash,
            time,
            signer,
            body,
        }
    }
}

fn check_manager_scope(role: Role, scope: &Scope) -> Result<(), LogError> {
    if role == Role::Manager && *scope != Scope::All {
        return Err(LogError::ManagerScope);
    }
    Ok(())
}

/// Replays a whole log from its genesis. `Empty` if there are no entries,
/// `WrongVault` if the genesis belongs to another vault.
pub fn replay(vault_id: Uuid, entries: &[LogEntry]) -> Result<LogState, LogError> {
    let (genesis, rest) = entries.split_first().ok_or(LogError::Empty)?;
    if genesis.vault_id() != vault_id {
        return Err(LogError::WrongVault);
    }
    let mut state = LogState::from_genesis(genesis)?;
    for entry in rest {
        state.apply(entry)?;
    }
    Ok(state)
}

/// The unsigned genesis entry for a new vault: seq 0, zero previous hash,
/// signed (by the caller) as `creator`.
#[allow(clippy::too_many_arguments)]
pub fn genesis_entry(
    vault_id: Uuid,
    time: i64,
    creator: Uuid,
    keys: PublicKeys,
    key_id: u32,
    vk_commit: Commitment,
    cak_key_id: u32,
    cak_commit: Commitment,
) -> UnsignedEntry {
    UnsignedEntry {
        vault_id,
        seq: 0,
        prev_hash: GENESIS_PREV_HASH,
        time,
        signer: creator,
        body: EntryBody::Genesis {
            creator,
            keys,
            key_id,
            vk_commit,
            cak_key_id,
            cak_commit,
        },
    }
}

/// Checks a full log (seq 0 onward) against a remembered checkpoint.
/// `Rollback` when the log ends before `checkpoint.seq`; `Fork` when the
/// entry at that seq has another hash. This compares hashes only: run
/// [`replay`] on the same entries first, so an unverified log a server
/// sent is never taken as consistent.
pub fn check_checkpoint(entries: &[LogEntry], checkpoint: Checkpoint) -> Result<(), LogError> {
    let entry = usize::try_from(checkpoint.seq)
        .ok()
        .and_then(|i| entries.get(i))
        .ok_or(LogError::Rollback)?;
    if entry.hash() != checkpoint.hash {
        return Err(LogError::Fork);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

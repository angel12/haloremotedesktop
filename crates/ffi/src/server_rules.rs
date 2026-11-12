//! Directory group rules in a vault's members screen (LDAP spec §5.1-§5.3,
//! §5.7, §7.1): which groups grant access, adding and removing a rule, and
//! signing the removal of rules a server administrator deleted.
//!
//! A rule is a signed `rule_add` / `rule_remove` log entry, posted like any
//! member change ([`VaultMembers::mutate`]: verified fresh head, one retry on
//! `log_conflict`). The verified log is authoritative for which rules are
//! live and what they grant; the server's `GET /rules` only adds the number
//! of matching users and whether an administrator deleted the rule. A rule
//! names credential ids only: the `add` or `change` that fulfils it carries
//! the key commitments.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use halo_server_api::{AppendLogRequest, Blob};
use halo_vault_log::{
    EntryBody, LogEntry, Role, Rule, Scope, MAX_GROUP_DN_LEN, MAX_GROUP_NAME_LEN,
};
use uuid::Uuid;

use crate::error::HaloError;
use crate::server_account::ServerAccount;
use crate::server_members::{
    role_in, role_out, scope_in, scope_out, sign, CredentialScope, MemberRole, Posting,
    RotationReason, Step, VaultMembers,
};
use crate::server_trust::now_secs;

/// One group rule of a vault.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GroupRuleInfo {
    pub rule_id: String,
    pub group_dn: String,
    pub group_name: String,
    pub role: MemberRole,
    pub scope: CredentialScope,
    /// Active directory users in the group now, as the server counts them.
    pub matching_users: u32,
    /// A server administrator deleted the rule; a Manager's app signs its
    /// removal the next time it opens the vault.
    pub removed_by_admin: bool,
}

/// A directory group found by [`VaultMembers::search_groups`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DirectoryGroupInfo {
    pub dn: String,
    pub name: String,
}

/// Display names of every rule the log ever added (removed ones included, a
/// member can still cite a dead rule).
pub(crate) fn group_names(log: &[LogEntry]) -> HashMap<Uuid, String> {
    log.iter()
        .filter_map(|e| match e.body() {
            EntryBody::RuleAdd { rule } => Some((rule.id, rule.group_name.clone())),
            _ => None,
        })
        .collect()
}

/// The group names behind a membership's rules, sorted, without repeats.
pub(crate) fn via_groups(names: &HashMap<Uuid, String>, via_rules: &[Uuid]) -> Vec<String> {
    let mut out: Vec<String> = via_rules
        .iter()
        .filter_map(|id| names.get(id).cloned())
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out.dedup();
    out
}

/// Vaults with an admin-removal pass under way (at most one per vault).
fn passes() -> &'static Mutex<HashSet<Uuid>> {
    static PASSES: OnceLock<Mutex<HashSet<Uuid>>> = OnceLock::new();
    PASSES.get_or_init(Mutex::default)
}

struct PassGuard(Uuid);

impl PassGuard {
    fn claim(vault: Uuid) -> Option<PassGuard> {
        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
        held.insert(vault).then(|| PassGuard(vault))
    }
}

impl Drop for PassGuard {
    fn drop(&mut self) {
        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
        held.remove(&self.0);
    }
}

/// Holds a vault's pass as a running one would (tests).
#[cfg(test)]
pub(crate) fn claim_for_tests(vault: Uuid) -> impl Drop {
    PassGuard::claim(vault).expect("no pass was running")
}

/// A DN compared loosely. The same algorithm as
/// `halo_server_ldap::normalize_dn` (the server's own rule comparison; this
/// crate doesn't depend on ldap3): lower case, spaces around unescaped `,`
/// `=` and `;` removed, `;` read as `,`. Keep the two in step; the unit test
/// below holds the server's test vectors.
fn normal_dn(dn: &str) -> String {
    let mut out = String::with_capacity(dn.len());
    let mut escaped = false;
    let mut skip_space = true;
    for c in dn.chars() {
        if escaped {
            out.extend(c.to_lowercase());
            escaped = false;
            skip_space = false;
            continue;
        }
        match c {
            '\\' => {
                out.push(c);
                escaped = true;
                skip_space = false;
            }
            ',' | '=' | ';' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(if c == ';' { ',' } else { c });
                skip_space = true;
            }
            ' ' if skip_space => {}
            c => {
                out.extend(c.to_lowercase());
                skip_space = false;
            }
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// A group's display name when none was given: the value of the DN's first
/// RDN (the CN), else the DN itself, cut to the name limit.
fn name_from_dn(dn: &str) -> String {
    let mut first = dn;
    let mut escaped = false;
    for (i, c) in dn.char_indices() {
        match c {
            '\\' if !escaped => escaped = true,
            ',' if !escaped => {
                first = &dn[..i];
                break;
            }
            _ => escaped = false,
        }
    }
    let value = first.split_once('=').map_or(first, |(_, v)| v).trim();
    let name = if value.is_empty() { dn } else { value };
    let mut end = name.len().min(MAX_GROUP_NAME_LEN);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

impl VaultMembers {
    /// Signs `rule_remove` for one rule, if it is still live.
    fn remove_rule_entry(&self, rule_id: Uuid) -> Result<bool, HaloError> {
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            if !fresh.state.rules.contains_key(&rule_id) {
                // Already gone (another Manager signed it first).
                return Ok(Step::Nothing);
            }
            let entry = sign(
                &fresh.me,
                fresh
                    .state
                    .next_entry(self.my_id(), now_secs(), EntryBody::RuleRemove { rule_id }),
            )?;
            Ok(Step::Post(
                Posting::Append(AppendLogRequest {
                    escrow: None,
                    entry: Blob(entry.to_bytes().to_vec()),
                    grant: None,
                }),
                None,
            ))
        })
    }

    /// Signs the removal of every rule the server reports as deleted by an
    /// administrator and the verified log still holds. Best effort: returns
    /// the group names (from the log) of those signed and ignores failures
    /// (retried at the next open). Rule ids the log doesn't hold are ignored.
    pub(crate) fn sign_admin_removed_rules(&self) -> Vec<String> {
        let Ok(fresh) = self.refresh_unchecked() else {
            return Vec::new();
        };
        if !fresh.state.is_manager(self.my_id()) || fresh.state.rules.is_empty() {
            return Vec::new();
        }
        let vault = self.vault;
        let Ok(listed) = self
            .account
            .call(|api, access| async move { api.rules(&access, vault).await })
        else {
            return Vec::new();
        };
        let mut signed = Vec::new();
        for rule in listed.rules {
            let Some(live) = fresh.state.rules.get(&rule.rule_id) else {
                continue;
            };
            if rule.admin_removed && matches!(self.remove_rule_entry(rule.rule_id), Ok(true)) {
                signed.push(live.group_name.clone());
            }
        }
        signed
    }
}

/// After a Manager's unlock: signs the removal of administrator-deleted rules
/// on a thread of its own, so the unlock never waits for the network. Skipped
/// unless the cached log holds a live rule and this device manages the vault.
pub(crate) fn sign_admin_removed_in_background(account: &Arc<ServerAccount>, entry_id: &str) {
    let Some(core) = account
        .registry()
        .ok()
        .and_then(|r| r.core(entry_id.to_owned()).ok())
    else {
        return;
    };
    let Some(vault) = core.header_vault_id() else {
        return;
    };
    let has_rules = core
        .stored_trust()
        .ok()
        .and_then(|t| halo_vault_log::replay(vault, &t.log).ok())
        .is_some_and(|s| s.is_manager(account.user_id()) && !s.rules.is_empty());
    if !has_rules {
        return;
    }
    // One pass per vault: a second unlock meanwhile starts none.
    let Some(pass) = PassGuard::claim(vault) else {
        return;
    };
    let (account, entry_id) = (account.clone(), entry_id.to_owned());
    // If the thread can't start, the next open tries again.
    let _ = std::thread::Builder::new()
        .name("halo-rules".to_owned())
        .spawn(move || {
            let _pass = pass;
            let Ok(members) = account.vault_members(entry_id.clone()) else {
                return;
            };
            let names = members.sign_admin_removed_rules();
            if !names.is_empty() {
                if let Some(l) = account.listener() {
                    l.members_changed(entry_id.clone());
                    l.group_rules_removed_by_admin(entry_id, names);
                }
            }
        });
}

#[uniffi::export]
impl VaultMembers {
    /// The vault's group rules: the verified log's live rules with the
    /// server's counts and admin-removal flags. Sorted by group name.
    pub fn rules(&self) -> Result<Vec<GroupRuleInfo>, HaloError> {
        let fresh = self.refresh_unchecked()?;
        let vault = self.vault;
        let served: HashMap<Uuid, (u32, bool)> = self
            .account
            .call(|api, access| async move { api.rules(&access, vault).await })?
            .rules
            .into_iter()
            .map(|r| (r.rule_id, (r.matching_users, r.admin_removed)))
            .collect();
        let mut out: Vec<GroupRuleInfo> = fresh
            .state
            .rules
            .values()
            .map(|r| {
                let (matching, removed) = served.get(&r.id).copied().unwrap_or_default();
                GroupRuleInfo {
                    rule_id: r.id.to_string(),
                    group_dn: r.group_dn.clone(),
                    group_name: r.group_name.clone(),
                    role: role_out(r.role),
                    scope: scope_out(&r.scope),
                    matching_users: matching,
                    removed_by_admin: removed,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            a.group_name
                .to_lowercase()
                .cmp(&b.group_name.to_lowercase())
                .then(a.rule_id.cmp(&b.rule_id))
        });
        Ok(out)
    }

    /// Directory groups whose names start with `query` (an empty query lists
    /// the first ones). Fails like the server's search: `NotAllowed` for
    /// someone who manages no vault, and an error when the server has no
    /// directory or can't reach it.
    pub fn search_groups(&self, query: String) -> Result<Vec<DirectoryGroupInfo>, HaloError> {
        let query = query.trim().to_owned();
        let found = self.account.call(|api, access| {
            let query = query.clone();
            async move { api.directory_groups(&access, &query).await }
        })?;
        Ok(found
            .groups
            .into_iter()
            .map(|g| DirectoryGroupInfo {
                dn: g.dn,
                name: g.name,
            })
            .collect())
    }

    /// Adds a rule: members of the directory group get `role` (Viewer or
    /// Editor, never Manager) with `scope`. Returns the rule's id. Managers
    /// only (`NotAllowed`). A Selected or None scope on a vault whose
    /// credentials key is still derived rotates first, as `add` does (§6.3).
    pub fn add_rule(
        &self,
        group_dn: String,
        group_name: String,
        role: MemberRole,
        scope: CredentialScope,
    ) -> Result<String, HaloError> {
        let group_dn = group_dn.trim().to_owned();
        let mut group_name = group_name.trim().to_owned();
        if group_dn.is_empty() {
            return Err(HaloError::invalid("Choose a directory group."));
        }
        if group_name.is_empty() {
            group_name = name_from_dn(&group_dn);
        }
        if group_dn.len() > MAX_GROUP_DN_LEN || group_name.len() > MAX_GROUP_NAME_LEN {
            return Err(HaloError::invalid("That group's name is too long."));
        }
        if role == MemberRole::Manager {
            return Err(HaloError::invalid(
                "A group rule can give Viewer or Editor, not Manager. Add Managers one by one.",
            ));
        }
        let (role, scope): (Role, Scope) = (role_in(role), scope_in(scope)?);
        if matches!(&scope, Scope::Selected(ids) if ids.is_empty()) {
            return Err(HaloError::invalid("Pick at least one credential."));
        }
        let rule = Rule {
            id: Uuid::new_v4(),
            group_dn,
            group_name,
            role,
            scope,
        };
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            let dn = normal_dn(&rule.group_dn);
            if fresh.state.rules.values().any(|r| {
                normal_dn(&r.group_dn) == dn && r.role == rule.role && r.scope == rule.scope
            }) {
                return Err(HaloError::invalid("This group already has that rule."));
            }
            if let Scope::Selected(ids) = &rule.scope {
                // Ids only, but each must be a credential this device can
                // open: it will seal their keys when it fulfils the rule.
                self.core.with_unlocked(|repo, _, _, _| {
                    repo.credential_keys(ids).map(|_| ()).map_err(|_| {
                        HaloError::invalid(
                            "One of those credentials can't be shared. Pick from the vault's credentials.",
                        )
                    })
                })?;
            }
            if fresh.state.cak_key_id == halo_core_vault::CAK_DERIVED_KEY_ID
                && rule.scope != Scope::All
            {
                // §6.3: everyone with the VK can derive this CAK.
                self.rotate_vault(RotationReason::DerivedCak)?;
                return Ok(Step::Again);
            }
            let entry = sign(
                &fresh.me,
                fresh.state.next_entry(
                    self.my_id(),
                    now_secs(),
                    EntryBody::RuleAdd { rule: rule.clone() },
                ),
            )?;
            Ok(Step::Post(
                Posting::Append(AppendLogRequest {
                    escrow: None,
                    entry: Blob(entry.to_bytes().to_vec()),
                    grant: None,
                }),
                None,
            ))
        })?;
        Ok(rule.id.to_string())
    }

    /// Removes a rule (signs `rule_remove`). Members it admitted stay until
    /// the server finds they no longer match a live rule. Managers only.
    pub fn remove_rule(&self, rule_id: String) -> Result<(), HaloError> {
        let id = Uuid::parse_str(&rule_id).map_err(|_| HaloError::not_found())?;
        self.remove_rule_entry(id)?;
        Ok(())
    }
}

#[cfg(test)]
mod normal_dn_tests {
    use super::normal_dn;

    /// The cases of `halo_server_ldap::normalize_dn`'s own test.
    #[test]
    fn matches_the_servers_normalisation() {
        assert_eq!(
            normal_dn(" CN=Dana , OU=People ,DC=Halo, dc=test "),
            "cn=dana,ou=people,dc=halo,dc=test"
        );
        assert_eq!(normal_dn("CN=A, DC=X"), normal_dn("cn=a,dc=x"));
        assert_ne!(normal_dn("cn=a,dc=x"), normal_dn("cn=b,dc=x"));
        assert_eq!(normal_dn("cn=a\\, b,dc=x"), "cn=a\\, b,dc=x");
        assert_eq!(normal_dn("CN=A\\, B;DC=X"), "cn=a\\, b,dc=x");
    }
}

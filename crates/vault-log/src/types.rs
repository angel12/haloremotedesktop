//! Value types shared by the log's entries.

use uuid::Uuid;

/// A 32-byte commitment to a key (spec §3.2). It reveals nothing about the key
/// but lets a holder prove it has the right one.
pub type Commitment = [u8; 32];

/// A member's public keys, as pinned by the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKeys {
    /// X25519 public key, used to seal keys to the member.
    pub x25519: [u8; 32],
    /// Ed25519 public key, which verifies the member's signatures.
    pub ed25519: [u8; 32],
}

/// A member's role. Wire values: Viewer 1, Editor 2, Manager 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// Reads only.
    Viewer,
    /// Reads and writes.
    Editor,
    /// Reads, writes and manages membership.
    Manager,
}

impl Role {
    /// Whether the role may write to the vault (Editor and Manager).
    pub fn can_write(self) -> bool {
        matches!(self, Role::Editor | Role::Manager)
    }

    pub(crate) fn to_wire(self) -> u8 {
        match self {
            Role::Viewer => 1,
            Role::Editor => 2,
            Role::Manager => 3,
        }
    }

    pub(crate) fn from_wire(tag: u8) -> Option<Role> {
        match tag {
            1 => Some(Role::Viewer),
            2 => Some(Role::Editor),
            3 => Some(Role::Manager),
            _ => None,
        }
    }
}

/// Which credentials a member can read. Wire tag: All 0, None 1, Selected 2.
///
/// `Selected` carries credential ids; on the wire they are strictly ascending.
/// `Selected(vec![])` is allowed and is distinct from `None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every credential, including future ones.
    All,
    /// No credentials.
    None,
    /// Exactly these credentials.
    Selected(Vec<Uuid>),
}

impl Scope {
    /// Whether the scope covers `credential_id`.
    pub fn covers(&self, credential_id: Uuid) -> bool {
        match self {
            Scope::All => true,
            Scope::None => false,
            Scope::Selected(ids) => ids.contains(&credential_id),
        }
    }

    /// True when `new` covers fewer credentials than `self`: All to None,
    /// All to Selected, Selected to None (when anything was selected), and
    /// Selected to Selected missing any old id. Narrowing a member's scope
    /// needs a key rotation, since the member already holds the keys.
    pub fn narrowed_by(&self, new: &Scope) -> bool {
        match (self, new) {
            (Scope::None, _) | (_, Scope::All) => false,
            (Scope::All, _) => true,
            (Scope::Selected(old), Scope::None) => !old.is_empty(),
            (Scope::Selected(old), Scope::Selected(kept)) => {
                old.iter().any(|id| !kept.contains(id))
            }
        }
    }
}

/// The commitment to one credential key (spec §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CkCommitment {
    /// The credential the key belongs to.
    pub credential_id: Uuid,
    /// The commitment to the credential key.
    pub commitment: Commitment,
}

/// One member's credential-key commitments, as listed by a rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCks {
    /// The member.
    pub user: Uuid,
    /// Their new credential-key commitments, strictly ascending by id.
    pub ck_commits: Vec<CkCommitment>,
}

/// Longest allowed [`Rule::group_dn`], in bytes of UTF-8.
pub const MAX_GROUP_DN_LEN: usize = 1024;
/// Longest allowed [`Rule::group_name`], in bytes of UTF-8.
pub const MAX_GROUP_NAME_LEN: usize = 256;

/// A group rule's grant: members of the directory group get `role` and
/// `scope` in the vault. The role is Viewer or Editor (replay refuses a
/// Manager rule). A `Selected` scope names credential ids only; the `add` or
/// `change` that fulfils the rule carries the key commitments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Rule {
    /// The rule's id; never reused in one log, even after removal.
    pub id: Uuid,
    /// The directory group's DN: non-empty, at most [`MAX_GROUP_DN_LEN`] bytes.
    pub group_dn: String,
    /// The group's display name, at most [`MAX_GROUP_NAME_LEN`] bytes.
    /// Display only.
    pub group_name: String,
    /// The role granted.
    pub role: Role,
    /// The scope granted; a `Selected` scope's ids are strictly ascending.
    pub scope: Scope,
}

/// The strongest result of several rules (spec §5.3): the highest role, and
/// the widest scope: All over Selected (the sorted union of the rules'
/// ids) over None. `None` when there are no rules.
pub fn rule_result<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> Option<(Role, Scope)> {
    let mut role: Option<Role> = None;
    let mut all = false;
    let mut union: Option<std::collections::BTreeSet<Uuid>> = None;
    for rule in rules {
        role = Some(role.map_or(rule.role, |r| r.max(rule.role)));
        match &rule.scope {
            Scope::All => all = true,
            Scope::None => {}
            Scope::Selected(ids) => union.get_or_insert_with(Default::default).extend(ids),
        }
    }
    let role = role?;
    let scope = if all {
        Scope::All
    } else if let Some(ids) = union {
        Scope::Selected(ids.into_iter().collect())
    } else {
        Scope::None
    };
    Some((role, scope))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    fn rule(n: u8, role: Role, scope: Scope) -> Rule {
        Rule {
            id: id(n),
            group_dn: format!("cn=g{n}"),
            group_name: String::new(),
            role,
            scope,
        }
    }

    fn sel(ids: &[u8]) -> Scope {
        Scope::Selected(ids.iter().map(|&n| id(n)).collect())
    }

    #[test]
    fn no_rules_no_result() {
        assert_eq!(rule_result(&[]), None);
    }

    #[test]
    fn one_rule_is_its_own_result() {
        let r = rule(1, Role::Viewer, sel(&[3]));
        assert_eq!(rule_result([&r]), Some((Role::Viewer, sel(&[3]))));
    }

    #[test]
    fn editor_beats_viewer() {
        let rules = [
            rule(1, Role::Viewer, Scope::None),
            rule(2, Role::Editor, Scope::None),
        ];
        assert_eq!(&rule_result(&rules), &Some((Role::Editor, Scope::None)));
    }

    #[test]
    fn all_beats_selected_beats_none() {
        let a = rule(1, Role::Viewer, Scope::All);
        let s = rule(2, Role::Viewer, sel(&[1]));
        let n = rule(3, Role::Viewer, Scope::None);
        assert_eq!(rule_result([&n, &s, &a]).unwrap().1, Scope::All);
        assert_eq!(rule_result([&n, &s]).unwrap().1, sel(&[1]));
        assert_eq!(rule_result([&n]).unwrap().1, Scope::None);
        assert_eq!(rule_result([&n, &n]).unwrap().1, Scope::None);
    }

    #[test]
    fn selected_unions_sorted_and_deduplicated() {
        let rules = [
            rule(1, Role::Viewer, sel(&[5, 9])),
            rule(2, Role::Viewer, sel(&[2, 5])),
        ];
        assert_eq!(rule_result(&rules).unwrap().1, sel(&[2, 5, 9]));
    }

    #[test]
    fn empty_selected_beats_none() {
        let rules = [
            rule(1, Role::Viewer, Scope::None),
            rule(2, Role::Viewer, sel(&[])),
        ];
        assert_eq!(rule_result(&rules).unwrap().1, sel(&[]));
    }

    #[test]
    fn order_does_not_matter() {
        let rules = [
            rule(1, Role::Editor, sel(&[7])),
            rule(2, Role::Viewer, sel(&[1])),
            rule(3, Role::Viewer, Scope::None),
        ];
        let mut rev = rules.clone();
        rev.reverse();
        assert_eq!(rule_result(&rules), rule_result(&rev));
    }
}

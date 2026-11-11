use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Blob, Role, Scope};

/// One directory group, as `GET /directory/groups` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupOut {
    /// The group's distinguished name.
    pub dn: String,
    /// Display name.
    pub name: String,
}

/// `GET /directory/groups?q=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupsQuery {
    /// Name prefix; empty (or absent) lists the first 50 groups.
    #[serde(default)]
    pub q: String,
}

/// `GET /directory/groups` → 200 (at most 50).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupsResponse {
    pub groups: Vec<GroupOut>,
}

/// One group rule of a vault, as `GET /vaults/{v}/rules` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleOut {
    pub rule_id: Uuid,
    pub group_dn: String,
    pub group_name: String,
    pub role: Role,
    pub scope: Scope,
    /// Active directory users currently in the group.
    pub matching_users: u32,
    /// A server admin deleted the rule; a Manager's app signs `rule_remove`.
    pub admin_removed: bool,
}

/// `GET /vaults/{v}/rules` → 200, for any member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesResponse {
    pub rules: Vec<RuleOut>,
}

/// A directory user a rule says should be a member but whose grant no
/// Manager has made yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingGrantOut {
    pub user_id: Uuid,
    pub username: String,
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    pub role: Role,
    pub scope: Scope,
    /// The rules that produce this grant.
    pub rule_ids: Vec<Uuid>,
}

/// `GET /vaults/{v}/pending-grants` → 200, for Managers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingGrantsResponse {
    pub pending: Vec<PendingGrantOut>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(
        value: &T,
    ) -> serde_json::Value {
        let wire = serde_json::to_value(value).unwrap();
        assert_eq!(&serde_json::from_value::<T>(wire.clone()).unwrap(), value);
        wire
    }

    #[test]
    fn group_types_shapes() {
        assert_eq!(
            round_trip(&GroupsQuery { q: "eng".into() }),
            json!({ "q": "eng" })
        );
        assert_eq!(
            round_trip(&GroupsResponse {
                groups: vec![GroupOut {
                    dn: "cn=eng,ou=groups,dc=x".into(),
                    name: "eng".into()
                }]
            }),
            json!({ "groups": [{ "dn": "cn=eng,ou=groups,dc=x", "name": "eng" }] })
        );
    }

    #[test]
    fn groups_query_q_defaults_to_empty() {
        let q: GroupsQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(q.q, "");
    }

    #[test]
    fn rules_shape() {
        let id = Uuid::from_u128(4);
        assert_eq!(
            round_trip(&RulesResponse {
                rules: vec![RuleOut {
                    rule_id: id,
                    group_dn: "cn=eng,dc=x".into(),
                    group_name: "eng".into(),
                    role: Role::Editor,
                    scope: Scope::All,
                    matching_users: 3,
                    admin_removed: false,
                }]
            }),
            json!({ "rules": [{
                "rule_id": id, "group_dn": "cn=eng,dc=x", "group_name": "eng",
                "role": "editor", "scope": "all", "matching_users": 3, "admin_removed": false
            }] })
        );
    }

    #[test]
    fn pending_grants_shape() {
        let user = Uuid::from_u128(2);
        let rule = Uuid::from_u128(4);
        let wire = round_trip(&PendingGrantsResponse {
            pending: vec![PendingGrantOut {
                user_id: user,
                username: "dana".into(),
                public_x25519: Blob(vec![1; 32]),
                public_ed25519: Blob(vec![2; 32]),
                role: Role::Viewer,
                scope: Scope::Selected(vec![Uuid::from_u128(7)]),
                rule_ids: vec![rule],
            }],
        });
        let p = &wire["pending"][0];
        assert_eq!(p["user_id"], json!(user));
        assert_eq!(p["username"], json!("dana"));
        assert_eq!(p["role"], json!("viewer"));
        assert_eq!(p["scope"], json!({ "selected": [Uuid::from_u128(7)] }));
        assert_eq!(p["rule_ids"], json!([rule]));
        assert_eq!(
            p["public_x25519"],
            json!("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE")
        );
        assert_eq!(
            p["public_ed25519"],
            json!("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI")
        );
    }
}

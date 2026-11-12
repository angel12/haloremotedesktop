//! Wire types of the shared-vault endpoints: user search, the membership log,
//! members and key rotation.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Blob, Escrow, LogHead, Role, Scope, SealedCk};

/// The most entries a vault's membership log may hold. An append that would
/// pass it is refused with `log_invalid` ("the member log is full").
pub const MAX_LOG_ENTRIES: usize = 10_000;

/// The most bytes (the sum of the encoded entries) a vault's membership log
/// may hold, 64 MiB. An append that would pass it is refused like one that
/// passes [`MAX_LOG_ENTRIES`].
pub const MAX_LOG_BYTES: usize = 64 * 1024 * 1024;

/// One user found by `GET /users?q=`: enough to add them to a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserOut {
    pub id: Uuid,
    pub username: String,
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
}

/// Query of `GET /users`: usernames starting with `q`, case-insensitive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsersQuery {
    pub q: String,
}

/// `GET /users?q=` → 200: at most 50 users that have a key pair and aren't
/// disabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsersResponse {
    pub users: Vec<UserOut>,
}

/// Query of `GET /vaults/{v}/log`: entries with `seq > after` (all when absent).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
}

/// `GET /vaults/{v}/log` → 200: signed entries as opaque bytes, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogResponse {
    pub entries: Vec<Blob>,
}

/// One member as `GET /vaults/{v}/members` shows them (display data only;
/// the log is the authority).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberOut {
    pub user_id: Uuid,
    /// Empty for a member whose user was deleted.
    pub username: String,
    pub role: Role,
    pub scope: Scope,
    /// The member is *departed*: the log still lists them but they hold no
    /// live grant, because a server admin cut them off or their user was
    /// deleted. A Manager's app signs their `remove`.
    pub admin_removed: bool,
    /// When the grant was made; 0 for a deleted user (no grant remains).
    pub added_at: i64,
    /// Group rules that grant this member access (empty for a manual member).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_rules: Vec<Uuid>,
    /// With `admin_removed`: who cut the member off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_reason: Option<RemovedReason>,
}

/// Why a member is departed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovedReason {
    /// A server admin removed them (or deleted their user).
    Admin,
    /// The directory no longer lets them in (left the group, disabled, gone).
    Directory,
}

/// `GET /vaults/{v}/members` → 200, for any member of the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembersResponse {
    pub members: Vec<MemberOut>,
    pub rotation_due: bool,
    /// The vault's current key generation.
    pub key_id: u32,
}

/// The sealed keys a member is granted, sent with an `add` or `change` entry
/// and in a rotation commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantKeys {
    pub user_id: Uuid,
    pub wrapped_vk: Blob,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapped_cak: Option<Blob>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrapped_cks: Vec<SealedCk>,
}

/// `POST /vaults/{v}/log` → 200 [`AppendLogResponse`]. `grant` accompanies
/// `add` and `change` entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendLogRequest {
    pub entry: Blob,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantKeys>,
    /// Re-escrowed keys, with a `change` entry that makes a Manager of a
    /// recoverable vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escrow: Option<Escrow>,
}

/// The new head after an append, and whether a rotation is now due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendLogResponse {
    pub head: LogHead,
    pub rotation_due: bool,
}

/// `POST /vaults/{v}/leave` → 204: the caller's own signed `remove` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaveRequest {
    pub entry: Blob,
}

/// `POST /vaults/{v}/rotations` (managers only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartRotationRequest {
    pub new_key_id: u32,
    /// The log head `seq` the rotation builds on.
    pub base_seq: u64,
}

/// `POST /vaults/{v}/rotations` → 201.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartRotationResponse {
    pub rotation_id: Uuid,
}

/// A record re-encrypted under the new key, waiting for the commit.
/// `from_seq` is the live record's `seq` it was made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedRecord {
    pub id: String,
    pub rtype: String,
    pub schema: u32,
    pub from_seq: u64,
    pub envelope: Blob,
    pub deleted: bool,
}

/// `PUT /vaults/{v}/rotations/{r}/records` → 204: at most
/// [`crate::MAX_BATCH_RECORDS`] records and [`crate::MAX_BODY_BYTES`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRequest {
    pub records: Vec<StagedRecord>,
}

/// `POST /vaults/{v}/rotations/{r}/commit`: the log entries (any `remove` or
/// `change`, then one `rotate`) and one [`GrantKeys`] per remaining member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRotationRequest {
    pub entries: Vec<Blob>,
    pub grants: Vec<GrantKeys>,
    /// The new generation's escrow, for a recoverable vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escrow: Option<Escrow>,
}

/// `POST /vaults/{v}/rotations/{r}/commit` → 200.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRotationResponse {
    pub key_id: u32,
    pub head: LogHead,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip<T>(value: &T) -> serde_json::Value
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let wire = serde_json::to_value(value).unwrap();
        assert_eq!(&serde_json::from_value::<T>(wire.clone()).unwrap(), value);
        wire
    }

    fn head() -> LogHead {
        LogHead {
            seq: 3,
            hash: Blob(vec![1; 32]),
        }
    }

    fn keys() -> GrantKeys {
        GrantKeys {
            user_id: Uuid::from_u128(2),
            wrapped_vk: Blob(vec![1]),
            wrapped_cak: None,
            wrapped_cks: vec![SealedCk {
                credential_id: Uuid::from_u128(7),
                sealed: Blob(vec![2]),
            }],
        }
    }

    #[test]
    fn users_and_log_queries() {
        let user = UserOut {
            id: Uuid::from_u128(1),
            username: "ana".into(),
            public_x25519: Blob(vec![1]),
            public_ed25519: Blob(vec![2]),
        };
        let wire = round_trip(&UsersResponse { users: vec![user] });
        assert_eq!(wire["users"][0]["username"], json!("ana"));
        assert_eq!(wire["users"][0]["public_x25519"], json!("AQ"));
        round_trip(&UsersQuery { q: "an".into() });
        let q: LogQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(q, LogQuery::default());
        assert_eq!(serde_json::to_value(q).unwrap(), json!({}));
        let wire = round_trip(&LogResponse {
            entries: vec![Blob(vec![1, 2, 3])],
        });
        assert_eq!(wire, json!({ "entries": ["AQID"] }));
    }

    #[test]
    fn members_response_shape() {
        let wire = round_trip(&MembersResponse {
            members: vec![MemberOut {
                user_id: Uuid::from_u128(2),
                username: "bo".into(),
                role: Role::Viewer,
                scope: Scope::Selected(vec![Uuid::from_u128(7)]),
                admin_removed: false,
                added_at: 100,
                via_rules: vec![Uuid::from_u128(8)],
                removed_reason: Some(RemovedReason::Directory),
            }],
            rotation_due: true,
            key_id: 2,
        });
        assert_eq!(wire["members"][0]["role"], json!("viewer"));
        assert_eq!(
            wire["members"][0]["scope"],
            json!({ "selected": [Uuid::from_u128(7)] })
        );
        assert_eq!(wire["members"][0]["added_at"], json!(100));
        assert_eq!(wire["members"][0]["via_rules"], json!([Uuid::from_u128(8)]));
        assert_eq!(wire["members"][0]["removed_reason"], json!("directory"));
        let plain: MemberOut = serde_json::from_value(json!({
            "user_id": Uuid::from_u128(2), "username": "bo", "role": "viewer",
            "scope": "all", "admin_removed": true, "added_at": 1
        }))
        .unwrap();
        assert!(plain.via_rules.is_empty() && plain.removed_reason.is_none());
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("via_rules").is_none() && value.get("removed_reason").is_none());
        assert_eq!(
            serde_json::to_value(RemovedReason::Admin).unwrap(),
            json!("admin")
        );
        assert_eq!(wire["rotation_due"], json!(true));
        assert_eq!(wire["key_id"], json!(2));
    }

    #[test]
    fn log_requests_and_responses() {
        let wire = round_trip(&AppendLogRequest {
            entry: Blob(vec![9]),
            grant: Some(keys()),
            escrow: None,
        });
        assert!(wire.get("escrow").is_none());
        assert_eq!(wire["grant"]["wrapped_vk"], json!("AQ"));
        assert!(wire["grant"].get("wrapped_cak").is_none());
        let bare: AppendLogRequest = serde_json::from_value(json!({ "entry": "CQ" })).unwrap();
        assert_eq!(bare.grant, None);
        assert_eq!(bare.escrow, None);
        let escrow = Escrow {
            key_id: 2,
            cak_key_id: 1,
            sealed_vk: Blob(vec![1]),
            sealed_cak: Blob(vec![2]),
        };
        let wire = round_trip(&AppendLogRequest {
            entry: Blob(vec![9]),
            grant: None,
            escrow: Some(escrow),
        });
        assert_eq!(wire["escrow"]["cak_key_id"], json!(1));
        let wire = round_trip(&AppendLogResponse {
            head: head(),
            rotation_due: false,
        });
        assert_eq!(wire["head"]["seq"], json!(3));
        round_trip(&LeaveRequest {
            entry: Blob(vec![1]),
        });
    }

    #[test]
    fn rotation_types() {
        round_trip(&StartRotationRequest {
            new_key_id: 2,
            base_seq: 5,
        });
        round_trip(&StartRotationResponse {
            rotation_id: Uuid::from_u128(8),
        });
        let wire = round_trip(&StageRequest {
            records: vec![StagedRecord {
                id: "h".into(),
                rtype: "host".into(),
                schema: 1,
                from_seq: 4,
                envelope: Blob(vec![1]),
                deleted: false,
            }],
        });
        assert_eq!(wire["records"][0]["from_seq"], json!(4));
        let wire = round_trip(&CommitRotationRequest {
            entries: vec![Blob(vec![1])],
            grants: vec![keys()],
            escrow: None,
        });
        assert_eq!(wire["grants"][0]["wrapped_cks"][0]["sealed"], json!("Ag"));
        let wire = round_trip(&CommitRotationResponse {
            key_id: 2,
            head: head(),
        });
        assert_eq!(wire["key_id"], json!(2));
    }
}

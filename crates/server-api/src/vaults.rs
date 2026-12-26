use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Blob;

/// Largest request body the server accepts (413 above it).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Most records in one `POST /vaults/{v}/records`.
pub const MAX_BATCH_RECORDS: usize = 200;
/// Largest `limit` for `GET /vaults/{v}/changes` (larger values are clamped).
pub const MAX_CHANGES_LIMIT: u32 = 500;
/// Envelope byte budget for a `/changes` page. The first visible record may
/// exceed it. A page that scans only hidden records can be empty.
pub const MAX_CHANGES_BYTES: usize = 8 * 1024 * 1024;

/// A member's role in a vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer,
    Editor,
    Manager,
}

impl Role {
    pub fn can_write(self) -> bool {
        matches!(self, Role::Editor | Role::Manager)
    }
}

/// Which credentials a member gets.
/// Wire form: `"all"`, `"none"` or `{ "selected": [credential record ids] }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    All,
    None,
    Selected(Vec<Uuid>),
}

/// `rtype` of a per-member overlay record (`key_id` 0, readable by its owner).
pub const RTYPE_OVERLAY: &str = "overlay";
/// `rtype` of a credential record (the unit a `Scope::Selected` names).
pub const RTYPE_CREDENTIAL: &str = "credential";

/// One credential key sealed to a credential of a `Scope::Selected` member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedCk {
    pub credential_id: Uuid,
    pub sealed: Blob,
}

/// The tip of a vault's membership log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogHead {
    pub seq: u64,
    /// The head entry's hash (32 bytes).
    pub hash: Blob,
}

/// The caller's grant on a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub role: Role,
    pub scope: Scope,
    /// The vault key generation `wrapped_vk` belongs to (1 before any rotation).
    pub key_id: u32,
    /// The credentials-all key generation; 1 means it is derived from the
    /// vault key and there is no `wrapped_cak`.
    pub cak_key_id: u32,
    /// The vault key sealed to the member's X25519 public key.
    pub wrapped_vk: Blob,
    /// The credentials-all key, for scope `All` with `cak_key_id` of 2 or more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapped_cak: Option<Blob>,
    /// The credential keys of a `Scope::Selected` member.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrapped_cks: Vec<SealedCk>,
}

/// One entry of `GET /vaults`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSummary {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub created_at: i64,
    pub grant: Grant,
    /// The membership log's head; `None` while the vault has no log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_head: Option<LogHead>,
    /// A member was removed (or narrowed) and the vault key not yet rotated.
    #[serde(default)]
    pub rotation_due: bool,
}

/// `GET /vaults` → 200.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultList {
    pub vaults: Vec<VaultSummary>,
}

/// `POST /vaults` → 201 with the new [`VaultSummary`]. The id may be one of
/// the caller's own deleted vaults (it is re-created, its `seq` carrying on).
/// 409 `vault_exists` (with the caller's [`VaultSummary`] in the error's
/// `vault`) if the caller already has this live vault; 409
/// `vault_id_unavailable` if the id is anyone else's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateVaultRequest {
    pub id: Uuid,
    /// The signed genesis log entry, committing to `key_id` 1 and
    /// `cak_key_id` 2.
    pub genesis: Blob,
    pub wrapped_vk: Blob,
    /// The credentials-all key (generation 2) sealed to the creator.
    pub wrapped_cak: Blob,
}

/// Query of `GET /vaults/{v}/changes`. `cursor` defaults to 0 (everything),
/// `limit` to [`MAX_CHANGES_LIMIT`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A stored record as the server returns it. A tombstone has `deleted: true`
/// and whatever envelope the deleting client sent (usually empty).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOut {
    pub id: String,
    pub rtype: String,
    pub schema: u32,
    /// Per-vault, strictly increasing; the engine's opaque `version`.
    pub seq: u64,
    pub envelope: Blob,
    pub deleted: bool,
    /// The key generation the envelope is sealed under; 0 for overlay records.
    pub key_id: u32,
}

/// `GET /vaults/{v}/changes` → 200: records with `seq > cursor`, ascending.
/// A `cursor` above `head` is refused with 409 `cursor_ahead` (the server
/// went back to a backup): the client resets its cursor to 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesResponse {
    pub records: Vec<RecordOut>,
    /// The last scanned `seq`, including records hidden from the caller, or
    /// the requested cursor if nothing was scanned. Pass as `cursor` next time.
    pub next_cursor: u64,
    /// When true, `next_cursor` must exceed the requested cursor. Continue
    /// scanning even if this page contains no visible records.
    pub more: bool,
    /// The vault's latest `seq` (0 if it never had a record).
    pub head: u64,
    /// A random id of the server's copy of the data. `halo-server restore`
    /// replaces it, so a device that sees a different one than last time
    /// starts over as for `cursor_ahead`, whatever its cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_epoch: Option<String>,
}

/// One record of a push. `base_seq` is the `seq` the client last saw, 0 for a
/// record it believes is new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordIn {
    pub id: String,
    pub rtype: String,
    pub schema: u32,
    pub base_seq: u64,
    pub envelope: Blob,
    #[serde(default)]
    pub deleted: bool,
    /// The key generation the envelope is sealed under; 0 for overlay records.
    pub key_id: u32,
}

/// `POST /vaults/{v}/records`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRequest {
    pub records: Vec<RecordIn>,
}

/// Outcome for one pushed record.
/// Wire form: `{ "result": "ok", "id", "seq" }` or
/// `{ "result": "conflict", "id", "server": RecordOut }`,
/// `{ "result": "stale_key", "id", "key_id" }` or
/// `{ "result": "forbidden", "id" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum PushResult {
    Ok {
        id: String,
        seq: u64,
    },
    Conflict {
        id: String,
        server: RecordOut,
    },
    /// The record's `key_id` is older than the vault's; `key_id` is the
    /// vault's current one. Pull, re-encrypt and push again.
    StaleKey {
        id: String,
        key_id: u32,
    },
    /// The caller's role or scope doesn't allow writing this record.
    Forbidden {
        id: String,
    },
}

/// `POST /vaults/{v}/records` → 200: one result per record, in request order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushResponse {
    pub results: Vec<PushResult>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record() -> RecordOut {
        RecordOut {
            id: "host-1".into(),
            rtype: "host".into(),
            schema: 1,
            seq: 7,
            envelope: Blob(vec![1, 2, 3]),
            deleted: false,
            key_id: 1,
        }
    }

    #[test]
    fn grants_and_vault_list_round_trip() {
        let list = VaultList {
            vaults: vec![VaultSummary {
                id: Uuid::from_u128(9),
                owner_id: Uuid::from_u128(3),
                created_at: 10,
                grant: Grant {
                    role: Role::Manager,
                    scope: Scope::All,
                    key_id: 1,
                    cak_key_id: 1,
                    wrapped_vk: Blob(vec![7; 8]),
                    wrapped_cak: None,
                    wrapped_cks: vec![],
                },
                log_head: None,
                rotation_due: false,
            }],
        };
        let value = serde_json::to_value(&list).unwrap();
        assert_eq!(value["vaults"][0]["grant"]["role"], json!("manager"));
        assert_eq!(value["vaults"][0]["grant"]["scope"], json!("all"));
        assert_eq!(serde_json::from_value::<VaultList>(value).unwrap(), list);
    }

    #[test]
    fn scopes_have_a_stable_wire_form() {
        assert_eq!(serde_json::to_value(Scope::None).unwrap(), json!("none"));
        assert_eq!(
            serde_json::to_value(Scope::Selected(vec![Uuid::from_u128(1)])).unwrap(),
            json!({ "selected": ["00000000-0000-0000-0000-000000000001"] })
        );
        assert!(Role::Editor.can_write() && !Role::Viewer.can_write());
    }

    #[test]
    fn changes_query_and_response() {
        let q: ChangesQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(q, ChangesQuery::default());
        let resp = ChangesResponse {
            records: vec![record()],
            next_cursor: 7,
            more: true,
            head: 12,
            store_epoch: Some("e1".into()),
        };
        let text = serde_json::to_string(&resp).unwrap();
        assert!(text.contains("\"envelope\":\"AQID\""));
        assert!(text.contains("\"head\":12"));
        assert!(text.contains("\"store_epoch\":\"e1\""));
        assert_eq!(
            serde_json::from_str::<ChangesResponse>(&text).unwrap(),
            resp
        );
    }

    #[test]
    fn push_round_trips_with_tagged_results() {
        let req: PushRequest = serde_json::from_value(json!({ "records": [
            { "id": "h", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQ", "key_id": 1 }
        ]}))
        .unwrap();
        assert!(!req.records[0].deleted);
        let resp = PushResponse {
            results: vec![
                PushResult::Ok {
                    id: "a".into(),
                    seq: 4,
                },
                PushResult::Conflict {
                    id: "host-1".into(),
                    server: record(),
                },
                PushResult::StaleKey {
                    id: "b".into(),
                    key_id: 3,
                },
                PushResult::Forbidden { id: "c".into() },
            ],
        };
        let value = serde_json::to_value(&resp).unwrap();
        assert_eq!(
            value["results"][0],
            json!({ "result": "ok", "id": "a", "seq": 4 })
        );
        assert_eq!(value["results"][1]["result"], json!("conflict"));
        assert_eq!(value["results"][1]["server"]["seq"], json!(7));
        assert_eq!(
            value["results"][2],
            json!({ "result": "stale_key", "id": "b", "key_id": 3 })
        );
        assert_eq!(
            value["results"][3],
            json!({ "result": "forbidden", "id": "c" })
        );
        assert_eq!(serde_json::from_value::<PushResponse>(value).unwrap(), resp);
        let create = CreateVaultRequest {
            id: Uuid::from_u128(1),
            genesis: Blob(vec![9]),
            wrapped_vk: Blob(vec![1]),
            wrapped_cak: Blob(vec![2]),
        };
        let text = serde_json::to_string(&create).unwrap();
        assert_eq!(
            serde_json::from_str::<CreateVaultRequest>(&text).unwrap(),
            create
        );
    }

    /// The Personal Key is derived on each device now; a grant that still
    /// carries the old `wrapped_pk` field parses, and the field is dropped.
    #[test]
    fn a_grant_with_the_old_wrapped_pk_field_parses_without_it() {
        let grant: Grant = serde_json::from_value(json!({
            "role": "viewer",
            "scope": "none",
            "key_id": 1,
            "cak_key_id": 1,
            "wrapped_vk": "Bw",
            "wrapped_pk": "BA",
        }))
        .unwrap();
        assert_eq!(grant.wrapped_vk, Blob(vec![7]));
        assert!(serde_json::to_value(&grant)
            .unwrap()
            .get("wrapped_pk")
            .is_none());
    }

    #[test]
    fn a_full_grant_and_summary_round_trip() {
        let summary = VaultSummary {
            id: Uuid::from_u128(9),
            owner_id: Uuid::from_u128(3),
            created_at: 10,
            grant: Grant {
                role: Role::Editor,
                scope: Scope::Selected(vec![Uuid::from_u128(5)]),
                key_id: 4,
                cak_key_id: 2,
                wrapped_vk: Blob(vec![1]),
                wrapped_cak: Some(Blob(vec![2])),
                wrapped_cks: vec![SealedCk {
                    credential_id: Uuid::from_u128(5),
                    sealed: Blob(vec![3]),
                }],
            },
            log_head: Some(LogHead {
                seq: 6,
                hash: Blob(vec![8; 32]),
            }),
            rotation_due: true,
        };
        let value = serde_json::to_value(&summary).unwrap();
        assert_eq!(value["grant"]["key_id"], json!(4));
        assert_eq!(value["grant"]["cak_key_id"], json!(2));
        assert_eq!(value["grant"]["wrapped_cak"], json!("Ag"));
        assert_eq!(
            value["grant"]["wrapped_cks"][0],
            json!({ "credential_id": Uuid::from_u128(5), "sealed": "Aw" })
        );
        assert!(value["grant"].get("wrapped_pk").is_none());
        assert_eq!(value["log_head"]["seq"], json!(6));
        assert_eq!(value["rotation_due"], json!(true));
        assert_eq!(
            serde_json::from_value::<VaultSummary>(value).unwrap(),
            summary
        );
    }

    #[test]
    fn record_key_ids_and_type_names() {
        let value = serde_json::to_value(record()).unwrap();
        assert_eq!(value["key_id"], json!(1));
        assert_eq!(RTYPE_OVERLAY, "overlay");
        assert_eq!(RTYPE_CREDENTIAL, "credential");
    }
}

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Blob;

/// Largest request body the server accepts (413 above it).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Most records in one `POST /vaults/{v}/records`.
pub const MAX_BATCH_RECORDS: usize = 200;
/// Largest `limit` for `GET /vaults/{v}/changes` (larger values are clamped).
pub const MAX_CHANGES_LIMIT: u32 = 500;
/// A `/changes` page also stops once its envelopes reach about this many
/// bytes (it always holds at least one record), so a page of large records
/// stays well under what clients read.
pub const MAX_CHANGES_BYTES: usize = 8 * 1024 * 1024;

/// A member's role in a vault. Slice 2 only creates `Manager` (the owner).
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

/// Which credentials a member gets. Slice 2 only creates `All`.
/// Wire form: `"all"`, `"none"` or `{ "selected": [record ids] }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    All,
    None,
    Selected(Vec<String>),
}

/// The caller's grant on a vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub role: Role,
    pub scope: Scope,
    /// The vault key sealed to the member's X25519 public key.
    pub wrapped_vk: Blob,
}

/// One entry of `GET /vaults`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSummary {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub created_at: i64,
    pub grant: Grant,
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
    pub wrapped_vk: Blob,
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
}

/// `GET /vaults/{v}/changes` → 200: records with `seq > cursor`, ascending.
/// A `cursor` above `head` is refused with 409 `cursor_ahead` (the server
/// went back to a backup): the client resets its cursor to 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesResponse {
    pub records: Vec<RecordOut>,
    /// Pass as `cursor` next time (the last record's `seq`, or the old cursor).
    pub next_cursor: u64,
    /// More records wait past `next_cursor`.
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
}

/// `POST /vaults/{v}/records`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRequest {
    pub records: Vec<RecordIn>,
}

/// Outcome for one pushed record.
/// Wire form: `{ "result": "ok", "id", "seq" }` or
/// `{ "result": "conflict", "id", "server": RecordOut }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum PushResult {
    Ok { id: String, seq: u64 },
    Conflict { id: String, server: RecordOut },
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
                    wrapped_vk: Blob(vec![7; 8]),
                },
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
            serde_json::to_value(Scope::Selected(vec!["c1".into()])).unwrap(),
            json!({ "selected": ["c1"] })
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
            { "id": "h", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQ" }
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
            ],
        };
        let value = serde_json::to_value(&resp).unwrap();
        assert_eq!(
            value["results"][0],
            json!({ "result": "ok", "id": "a", "seq": 4 })
        );
        assert_eq!(value["results"][1]["result"], json!("conflict"));
        assert_eq!(value["results"][1]["server"]["seq"], json!(7));
        assert_eq!(serde_json::from_value::<PushResponse>(value).unwrap(), resp);
        let create = CreateVaultRequest {
            id: Uuid::from_u128(1),
            wrapped_vk: Blob(vec![1]),
        };
        let text = serde_json::to_string(&create).unwrap();
        assert_eq!(
            serde_json::from_str::<CreateVaultRequest>(&text).unwrap(),
            create
        );
    }
}

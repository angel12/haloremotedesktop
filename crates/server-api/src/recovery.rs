//! Wire types of recovery: the Recovery Key, holders, recovery requests,
//! pending recovers and break-glass challenges.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Blob, GrantKeys, RecordOut, Role};

/// `GET /recovery/key`: the current Recovery Key's public half.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryKeyInfo {
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    pub created_at: i64,
    /// Successor statements, oldest first.
    pub successors: Vec<Blob>,
}

/// `PUT /recovery/key`: set up the first Recovery Key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutRecoveryKey {
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    /// The seed sealed to the calling holder.
    pub sealed_seed: Blob,
}

/// The Recovery Key seed sealed to one holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSeed {
    pub user_id: Uuid,
    pub sealed: Blob,
}

/// `POST /recovery/key/successor`: replace the Recovery Key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostSuccessor {
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    /// The old key's signed statement naming the new key.
    pub statement: Blob,
    pub sealed_seeds: Vec<SealedSeed>,
}

/// Whether a holder has the seed yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HolderState {
    Confirmed,
    Waiting,
}

/// A recovery holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub user_id: Uuid,
    pub username: String,
    pub state: HolderState,
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
}

/// A seed sealed for a waiting holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareSeed {
    pub sealed_seed: Blob,
}

/// `GET /recovery/seed`: the caller's own sealed seed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MySeed {
    pub sealed_seed: Blob,
    pub recovery_key_created_at: i64,
}

/// `POST /recovery/requests`: a user asks for recovery with fresh keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryRequestBody {
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    pub wrapped_by_passphrase: Blob,
    pub wrapped_by_recovery: Blob,
}

/// The state of a recovery request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Open,
    Approved,
    Denied,
    Cancelled,
    Expired,
}

/// Where one vault stands in a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestVaultState {
    Recovered,
    WaitingForHolder,
    WaitingForManager,
}

/// One vault in the caller's own request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestVault {
    pub vault_id: Uuid,
    pub state: RequestVaultState,
}

/// `GET /me/recovery-request`: the caller's own request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyRecoveryRequest {
    pub id: Uuid,
    pub state: RequestState,
    pub created_at: i64,
    pub expires_at: i64,
    pub vaults: Vec<RequestVault>,
}

/// An open request as a holder sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub device_name: Option<String>,
    pub ip: Option<String>,
    pub public_x25519: Blob,
    pub public_ed25519: Blob,
    pub old_public_x25519: Option<Blob>,
    pub old_public_ed25519: Option<Blob>,
    pub recoverable_vaults: u32,
    pub manager_vaults: u32,
}

/// `POST /recovery/requests/{id}/approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveRequest {
    /// The signed key-reset statement.
    pub statement: Blob,
}

/// What a member's scope covers, for display: `"all"`, `"none"` or
/// `{ "selected": count }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeSummary {
    All,
    None,
    Selected(u32),
}

/// `GET /recovery/pending`: a recover a holder can complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRecover {
    pub vault_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub role: Role,
    pub scope_summary: ScopeSummary,
}

/// The vault's escrowed keys, sealed to the Recovery Key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escrow {
    pub key_id: u32,
    pub cak_key_id: u32,
    pub sealed_vk: Blob,
    pub sealed_cak: Blob,
}

/// What a holder needs to complete one recover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryMaterial {
    pub log: Vec<Blob>,
    pub escrow: Escrow,
    pub new_public_x25519: Blob,
    pub new_public_ed25519: Blob,
    pub key_reset: Blob,
    pub credentials: Vec<RecordOut>,
}

/// `POST /recovery/pending/{vault}/{user}/recover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverRequest {
    pub entry: Blob,
    pub grant: GrantKeys,
}

/// A pending recover as a vault Manager sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerPendingRecover {
    pub user_id: Uuid,
    pub username: String,
    pub new_public_x25519: Blob,
    pub new_public_ed25519: Blob,
    pub key_reset: Option<Blob>,
    pub approved_at: i64,
    pub approved_by_name: Option<String>,
}

/// `PUT /vaults/{v}/escrow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutEscrow {
    pub entry: Blob,
    pub escrow: Escrow,
}

/// A break-glass challenge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: Blob,
}

/// The signed answer to a [`Challenge`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeAnswer {
    pub nonce: Blob,
    pub signature: Blob,
}

/// `PUT /me/recovery-key`: the user's own keys re-wrapped by their Recovery Key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryKeyUpdate {
    pub wrapped_by_recovery: Blob,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    fn b(n: u8) -> Blob {
        Blob(vec![n; 3])
    }

    fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
        value: &T,
    ) -> serde_json::Value {
        let wire = serde_json::to_value(value).unwrap();
        assert_eq!(&serde_json::from_value::<T>(wire.clone()).unwrap(), value);
        wire
    }

    #[test]
    fn enums_use_snake_case() {
        assert_eq!(round_trip(&HolderState::Waiting), json!("waiting"));
        assert_eq!(round_trip(&HolderState::Confirmed), json!("confirmed"));
        for (state, text) in [
            (RequestState::Open, "open"),
            (RequestState::Approved, "approved"),
            (RequestState::Denied, "denied"),
            (RequestState::Cancelled, "cancelled"),
            (RequestState::Expired, "expired"),
        ] {
            assert_eq!(round_trip(&state), json!(text));
        }
        assert_eq!(
            round_trip(&RequestVaultState::WaitingForHolder),
            json!("waiting_for_holder")
        );
        assert_eq!(
            round_trip(&RequestVaultState::WaitingForManager),
            json!("waiting_for_manager")
        );
        assert_eq!(
            round_trip(&RequestVaultState::Recovered),
            json!("recovered")
        );
        assert_eq!(round_trip(&ScopeSummary::All), json!("all"));
        assert_eq!(
            round_trip(&ScopeSummary::Selected(4)),
            json!({ "selected": 4 })
        );
    }

    #[test]
    fn key_types_round_trip() {
        let id = Uuid::from_u128(1);
        let info = RecoveryKeyInfo {
            public_x25519: b(1),
            public_ed25519: b(2),
            created_at: 5,
            successors: vec![b(3)],
        };
        let wire = round_trip(&info);
        assert_eq!(wire["successors"].as_array().unwrap().len(), 1);
        round_trip(&PutRecoveryKey {
            public_x25519: b(1),
            public_ed25519: b(2),
            sealed_seed: b(3),
        });
        let post = PostSuccessor {
            public_x25519: b(1),
            public_ed25519: b(2),
            statement: b(3),
            sealed_seeds: vec![SealedSeed {
                user_id: id,
                sealed: b(4),
            }],
        };
        assert_eq!(round_trip(&post)["sealed_seeds"][0]["user_id"], json!(id));
        let holder = Holder {
            user_id: id,
            username: "ada".into(),
            state: HolderState::Waiting,
            public_x25519: b(1),
            public_ed25519: b(2),
        };
        assert_eq!(round_trip(&holder)["state"], "waiting");
        round_trip(&ShareSeed { sealed_seed: b(1) });
        assert_eq!(
            round_trip(&MySeed {
                sealed_seed: b(1),
                recovery_key_created_at: 9
            })["recovery_key_created_at"],
            9
        );
        round_trip(&RecoveryKeyUpdate {
            wrapped_by_recovery: b(1),
        });
        round_trip(&Challenge { nonce: b(1) });
        round_trip(&ChallengeAnswer {
            nonce: b(1),
            signature: b(2),
        });
    }

    #[test]
    fn request_types_round_trip() {
        let id = Uuid::from_u128(2);
        round_trip(&RecoveryRequestBody {
            public_x25519: b(1),
            public_ed25519: b(2),
            wrapped_by_passphrase: b(3),
            wrapped_by_recovery: b(4),
        });
        let mine = MyRecoveryRequest {
            id,
            state: RequestState::Open,
            created_at: 1,
            expires_at: 2,
            vaults: vec![RequestVault {
                vault_id: id,
                state: RequestVaultState::WaitingForManager,
            }],
        };
        assert_eq!(
            round_trip(&mine)["vaults"][0]["state"],
            "waiting_for_manager"
        );
        let open = OpenRequest {
            id,
            user_id: id,
            username: "ada".into(),
            created_at: 1,
            expires_at: 2,
            device_name: None,
            ip: Some("10.0.0.1".into()),
            public_x25519: b(1),
            public_ed25519: b(2),
            old_public_x25519: Some(b(3)),
            old_public_ed25519: None,
            recoverable_vaults: 2,
            manager_vaults: 1,
        };
        let wire = round_trip(&open);
        assert_eq!(wire["device_name"], json!(null));
        assert_eq!(wire["recoverable_vaults"], 2);
        round_trip(&ApproveRequest { statement: b(1) });
    }

    #[test]
    fn recover_types_round_trip() {
        let id = Uuid::from_u128(3);
        let escrow = Escrow {
            key_id: 2,
            cak_key_id: 1,
            sealed_vk: b(1),
            sealed_cak: b(2),
        };
        let pending = PendingRecover {
            vault_id: id,
            user_id: id,
            username: "ada".into(),
            role: Role::Manager,
            scope_summary: ScopeSummary::None,
        };
        let wire = round_trip(&pending);
        assert_eq!(
            (wire["role"].clone(), wire["scope_summary"].clone()),
            (json!("manager"), json!("none"))
        );
        let material = RecoveryMaterial {
            log: vec![b(1)],
            escrow: escrow.clone(),
            new_public_x25519: b(2),
            new_public_ed25519: b(3),
            key_reset: b(4),
            credentials: vec![RecordOut {
                id: "r".into(),
                rtype: "credential".into(),
                schema: 1,
                seq: 1,
                envelope: b(5),
                deleted: false,
                key_id: 2,
            }],
        };
        assert_eq!(round_trip(&material)["credentials"][0]["id"], "r");
        round_trip(&RecoverRequest {
            entry: b(1),
            grant: GrantKeys {
                user_id: id,
                wrapped_vk: b(2),
                wrapped_cak: None,
                wrapped_cks: vec![],
            },
        });
        let manager = ManagerPendingRecover {
            user_id: id,
            username: "ada".into(),
            new_public_x25519: b(1),
            new_public_ed25519: b(2),
            key_reset: None,
            approved_at: 7,
            approved_by_name: Some("bob".into()),
        };
        assert_eq!(round_trip(&manager)["key_reset"], json!(null));
        round_trip(&PutEscrow {
            entry: b(1),
            escrow,
        });
    }
}

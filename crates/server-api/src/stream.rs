use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The first (text) message a client sends on `GET /stream`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamAuth {
    /// A current access token.
    pub access: String,
}

impl fmt::Debug for StreamAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StreamAuth { access: <redacted> }")
    }
}

/// Server → client text messages on `GET /stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StreamEvent {
    /// `{ "changed": vault_id, "seq": n }`: pull `/changes`.
    Changed { changed: Uuid, seq: u64 },
    /// `{ "vault_gone": vault_id }`: the vault was deleted or access removed.
    VaultGone { vault_gone: Uuid },
    /// `{ "members_changed": vault_id }`: refresh the member list and the log.
    MembersChanged { members_changed: Uuid },
    /// `{ "rekeyed": vault_id, "key_id": n }`: the vault key was rotated;
    /// pull the new grant and everything again.
    Rekeyed { rekeyed: Uuid, key_id: u32 },
    /// `{ "pending_grants": vault_id }`: the vault's pending grants changed;
    /// a Manager's app refreshes `GET /vaults/{v}/pending-grants`.
    PendingGrants { pending_grants: Uuid },
    /// `{ "signed_out": reason }`: the server closes the socket next.
    SignedOut { signed_out: SignOutReason },
    /// `{ "ready": true }`: the access token was accepted and pokes follow.
    Ready { ready: bool },
}

/// Why the server signed a device out of the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignOutReason {
    /// The device signed out, or an admin revoked it, or its refresh token was reused.
    Revoked,
    /// The account was disabled.
    Disabled,
    /// The account was deleted or its invite re-issued.
    Deleted,
    /// The first message didn't carry a valid access token.
    InvalidToken,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_use_the_spec_shapes() {
        let id = Uuid::from_u128(5);
        let cases = [
            (
                StreamEvent::Changed {
                    changed: id,
                    seq: 9,
                },
                json!({ "changed": id, "seq": 9 }),
            ),
            (
                StreamEvent::VaultGone { vault_gone: id },
                json!({ "vault_gone": id }),
            ),
            (
                StreamEvent::MembersChanged {
                    members_changed: id,
                },
                json!({ "members_changed": id }),
            ),
            (
                StreamEvent::Rekeyed {
                    rekeyed: id,
                    key_id: 2,
                },
                json!({ "rekeyed": id, "key_id": 2 }),
            ),
            (
                StreamEvent::PendingGrants { pending_grants: id },
                json!({ "pending_grants": id }),
            ),
            (
                StreamEvent::SignedOut {
                    signed_out: SignOutReason::Revoked,
                },
                json!({ "signed_out": "revoked" }),
            ),
            (StreamEvent::Ready { ready: true }, json!({ "ready": true })),
        ];
        for (event, wire) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<StreamEvent>(wire).unwrap(), event);
        }
    }

    #[test]
    fn unknown_reasons_parse_and_auth_redacts() {
        let event: StreamEvent = serde_json::from_value(json!({ "signed_out": "later" })).unwrap();
        assert_eq!(
            event,
            StreamEvent::SignedOut {
                signed_out: SignOutReason::Unknown
            }
        );
        let auth: StreamAuth = serde_json::from_value(json!({ "access": "tok" })).unwrap();
        assert_eq!(auth.access, "tok");
        assert!(!format!("{auth:?}").contains("tok"));
    }
}

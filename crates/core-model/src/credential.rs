use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::secret::SecretText;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub id: Uuid,
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub secret: CredentialSecret,
}

/// A member's private sign-in for one host ("Save for me"). Stored as an
/// overlay record sealed under the member's Personal Key, so no other member can read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayEntry {
    /// The host (a node id) this sign-in is for.
    pub host_id: Uuid,
    pub credential: Credential,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CredentialSecret {
    Password {
        password: SecretText,
    },
    SshKey {
        private_key: SecretText,
        passphrase: Option<SecretText>,
    },
    /// A Proxmox API token: the credential's user name is the token id
    /// (`user@realm!name`), this is its secret.
    ApiToken {
        secret: SecretText,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_debug_hides_secrets() {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: CredentialSecret::SshKey {
                private_key: SecretText::new("-----BEGIN OPENSSH PRIVATE KEY-----"),
                passphrase: Some(SecretText::new("swordfish")),
            },
        };
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("OPENSSH"));
        assert!(!dbg.contains("swordfish"));
    }

    #[test]
    fn credential_roundtrips() {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "domain-admin".into(),
            username: "admin".into(),
            domain: Some("CORP".into()),
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Credential>(&json).unwrap(), c);
    }

    #[test]
    fn api_token_roundtrips_and_hides_its_secret() {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "pve".into(),
            username: "halo@pve!console".into(),
            domain: None,
            secret: CredentialSecret::ApiToken {
                secret: SecretText::new("token-secret-value"),
            },
        };
        assert!(!format!("{c:?}").contains("token-secret-value"));
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains("\"kind\":\"api_token\""));
        assert_eq!(serde_json::from_str::<Credential>(&json).unwrap(), c);
    }
}

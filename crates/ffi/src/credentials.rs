use std::collections::BTreeMap;
use std::fmt;

use halo_core_model::{
    CredRef, Credential, CredentialSecret, Defaults, NodeKind, SecretText, Tree,
};
use halo_core_store::RTYPE_CREDENTIAL;
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{clean, parse_id, row, NodeRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CredKindTag {
    Password,
    SshKey,
    /// A Proxmox API token; the row's user name is the token id.
    ApiToken,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CredentialRow {
    pub id: String,
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub kind: CredKindTag,
    pub used_by: u32,
}

/// Secret material from the UI. Moved into `SecretText` without copying; never printed.
#[derive(uniffi::Enum)]
pub enum SecretInput {
    Password {
        password: String,
    },
    SshKey {
        private_key: String,
        passphrase: Option<String>,
    },
    ApiToken {
        secret: String,
    },
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretInput::Password { .. } => f.write_str("SecretInput::Password(***)"),
            SecretInput::SshKey { .. } => f.write_str("SecretInput::SshKey(***)"),
            SecretInput::ApiToken { .. } => f.write_str("SecretInput::ApiToken(***)"),
        }
    }
}

#[derive(Debug, uniffi::Record)]
pub struct CredentialInput {
    pub name: String,
    pub username: String,
    pub domain: Option<String>,
    pub secret: SecretInput,
}

#[derive(Debug, uniffi::Record)]
pub struct CredentialUpdate {
    pub name: Option<String>,
    pub username: Option<String>,
    /// `None` keeps the domain; an empty or whitespace-only value clears it.
    pub domain: Option<String>,
    pub clear_domain: bool,
    /// `None` keeps the existing secret.
    pub secret: Option<SecretInput>,
    /// With no new secret, switches between password and API token, keeping
    /// the stored secret. `None` (or the current type) changes nothing.
    #[uniffi(default = None)]
    pub kind: Option<CredKindTag>,
}

impl SecretInput {
    fn into_secret(self) -> Result<CredentialSecret, HaloError> {
        match self {
            SecretInput::Password { mut password } => {
                if password.is_empty() {
                    return Err(HaloError::invalid("Enter a password."));
                }
                Ok(CredentialSecret::Password {
                    password: SecretText::new(std::mem::take(&mut password)),
                })
            }
            SecretInput::SshKey {
                mut private_key,
                passphrase,
            } => {
                let private_key = SecretText::new(std::mem::take(&mut private_key));
                let passphrase = passphrase.filter(|p| !p.is_empty()).map(SecretText::new);
                halo_proto_ssh::parse_private_key(
                    private_key.expose(),
                    passphrase.as_ref().map(SecretText::expose),
                )
                .map_err(HaloError::from_key)?;
                Ok(CredentialSecret::SshKey {
                    private_key,
                    passphrase,
                })
            }
            SecretInput::ApiToken { mut secret } => {
                if secret.is_empty() {
                    return Err(HaloError::invalid("Enter the token secret."));
                }
                Ok(CredentialSecret::ApiToken {
                    secret: SecretText::new(std::mem::take(&mut secret)),
                })
            }
        }
    }
}

impl CredentialInput {
    /// The credential this form describes, with a new id.
    pub(crate) fn into_credential(self) -> Result<Credential, HaloError> {
        let mut credential = Credential {
            id: Uuid::new_v4(),
            name: clean(&self.name, "Enter a name.")?,
            username: self.username.trim().to_owned(),
            domain: clean_domain(self.domain),
            secret: self.secret.into_secret()?,
        };
        if matches!(credential.secret, CredentialSecret::ApiToken { .. }) {
            credential.domain = None;
        }
        Ok(credential)
    }
}

fn clean_domain(domain: Option<String>) -> Option<String> {
    domain
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
}

fn folder_credentials(d: &Defaults) -> impl Iterator<Item = CredRef> {
    [
        d.credential,
        d.rdp.credential,
        d.ssh.credential,
        d.vnc.credential,
        d.screen_sharing.credential,
        d.proxmox.credential,
        d.pikvm.credential,
    ]
    .into_iter()
}

/// Reuse requires one explicit slot and no other resolved connection, including
/// connections in Trash. Counting nodes alone misses sibling endpoints.
pub(crate) fn exclusive_to(tree: &Tree, id: Uuid, host: Uuid, endpoint: Uuid) -> bool {
    let wanted = CredRef::Saved(id);
    let mut slots = 0;
    for node in tree.iter() {
        match &node.kind {
            NodeKind::Folder(f) => {
                slots += folder_credentials(&f.defaults)
                    .filter(|&c| c == wanted)
                    .count();
            }
            NodeKind::Host(h) => {
                slots += usize::from(h.credential == wanted);
                for ep in h.endpoints.values() {
                    slots += usize::from(ep.credential == wanted);
                    if (node.id, ep.id) != (host, endpoint) {
                        match tree.resolve(node.id, ep.id) {
                            Ok(eff) if eff.credential.value != wanted => {}
                            // Be conservative if a connection cannot be resolved.
                            _ => return false,
                        }
                    }
                }
            }
        }
    }
    slots == 1
}

/// Ids of nodes that reference `id` from any credential slot. Nodes in the
/// Trash count too: restoring one must not leave a dangling reference.
fn users(tree: &Tree, id: Uuid) -> Vec<Uuid> {
    let wanted = CredRef::Saved(id);
    let mut out: Vec<Uuid> = tree
        .iter()
        .filter(|n| match &n.kind {
            NodeKind::Folder(f) => folder_credentials(&f.defaults).any(|c| c == wanted),
            NodeKind::Host(h) => {
                h.credential == wanted || h.endpoints.values().any(|e| e.credential == wanted)
            }
        })
        .map(|n| n.id)
        .collect();
    out.sort();
    out
}

fn credential_row(tree: &Tree, c: &Credential) -> CredentialRow {
    CredentialRow {
        id: c.id.to_string(),
        name: c.name.clone(),
        username: c.username.clone(),
        domain: c.domain.clone(),
        kind: kind_of(&c.secret),
        used_by: users(tree, c.id).len() as u32,
    }
}

fn kind_of(secret: &CredentialSecret) -> CredKindTag {
    match secret {
        CredentialSecret::Password { .. } => CredKindTag::Password,
        CredentialSecret::SshKey { .. } => CredKindTag::SshKey,
        CredentialSecret::ApiToken { .. } => CredKindTag::ApiToken,
    }
}

/// The stored secret under a new type, when it carries over: a password and
/// an API token are both one secret string.
fn retyped(secret: &CredentialSecret, kind: CredKindTag) -> Result<CredentialSecret, HaloError> {
    match (secret, kind) {
        (s, k) if kind_of(s) == k => Ok(s.clone()),
        (CredentialSecret::Password { password }, CredKindTag::ApiToken) => {
            Ok(CredentialSecret::ApiToken {
                secret: password.clone(),
            })
        }
        (CredentialSecret::ApiToken { secret }, CredKindTag::Password) => {
            Ok(CredentialSecret::Password {
                password: secret.clone(),
            })
        }
        _ => Err(HaloError::invalid(
            "Enter a new password or key to change the type.",
        )),
    }
}

fn credentials_changed() -> ChangeSet {
    ChangeSet {
        credentials: true,
        ..ChangeSet::default()
    }
}

fn existing(credentials: &BTreeMap<Uuid, Credential>, id: Uuid) -> Result<Credential, HaloError> {
    credentials
        .get(&id)
        .cloned()
        .ok_or_else(HaloError::not_found)
}

impl HaloCore {
    pub(crate) fn insert_credential(&self, credential: Credential) -> Result<String, HaloError> {
        self.write(move |repo, _, credentials, now| {
            repo.save_credential(&credential, now)
                .map_err(HaloError::from_repo)?;
            let id = credential.id;
            credentials.insert(id, credential);
            Ok((id.to_string(), credentials_changed()))
        })
    }
}

#[uniffi::export]
impl HaloCore {
    pub fn credentials(&self) -> Result<Vec<CredentialRow>, HaloError> {
        self.read(|tree, credentials| {
            let mut rows: Vec<CredentialRow> = credentials
                .values()
                .map(|c| credential_row(tree, c))
                .collect();
            rows.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then(a.id.cmp(&b.id))
            });
            Ok(rows)
        })
    }

    pub fn create_credential(&self, input: CredentialInput) -> Result<String, HaloError> {
        self.insert_credential(input.into_credential()?)
    }

    pub fn update_credential(&self, id: String, update: CredentialUpdate) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        let name = update
            .name
            .as_deref()
            .map(|n| clean(n, "Enter a name."))
            .transpose()?;
        let secret = update.secret.map(SecretInput::into_secret).transpose()?;
        self.write(move |repo, _, credentials, now| {
            let mut c = existing(credentials, id)?;
            if let Some(name) = name {
                c.name = name;
            }
            if let Some(username) = update.username {
                c.username = username.trim().to_owned();
            }
            if update.clear_domain {
                c.domain = None;
            } else if update.domain.is_some() {
                c.domain = clean_domain(update.domain);
            }
            if let Some(secret) = secret {
                c.secret = secret;
            } else if let Some(kind) = update.kind {
                c.secret = retyped(&c.secret, kind)?;
            }
            if matches!(c.secret, CredentialSecret::ApiToken { .. }) {
                c.domain = None;
            }
            repo.save_credential(&c, now)
                .map_err(HaloError::from_repo)?;
            credentials.insert(id, c);
            Ok(((), credentials_changed()))
        })
    }

    /// Refused with `InUse` while any node references the credential,
    /// including nodes in the Trash.
    pub fn delete_credential(&self, id: String) -> Result<(), HaloError> {
        let id = parse_id(&id)?;
        self.write(move |repo, tree, credentials, now| {
            existing(credentials, id)?;
            let using = users(tree, id);
            if !using.is_empty() {
                let names: Vec<String> = using
                    .iter()
                    .take(3)
                    .filter_map(|u| tree.get(*u).map(|n| n.name.clone()))
                    .collect();
                let more = if using.len() > 3 {
                    format!(" and {} more", using.len() - 3)
                } else {
                    String::new()
                };
                return Err(HaloError::in_use(format!(
                    "This credential is used by {}{more}. Change those first, or empty the Trash.",
                    names.join(", ")
                )));
            }
            repo.delete_record(id, RTYPE_CREDENTIAL, now)
                .map_err(HaloError::from_repo)?;
            credentials.remove(&id);
            Ok(((), credentials_changed()))
        })
    }

    pub fn credential_users(&self, id: String) -> Result<Vec<NodeRow>, HaloError> {
        let id = parse_id(&id)?;
        self.read(|tree, credentials| {
            if !credentials.contains_key(&id) {
                return Err(HaloError::not_found());
            }
            Ok(users(tree, id)
                .into_iter()
                .filter_map(|u| tree.get(u))
                .map(|n| row(tree, n))
                .collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::inspector::{CredChoice, Target};
    use crate::tree::{Position, ProtocolTag};
    use crate::ErrorKind;

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    fn password(name: &str) -> CredentialInput {
        CredentialInput {
            name: name.into(),
            username: "admin".into(),
            domain: Some("CORP".into()),
            secret: SecretInput::Password {
                password: "hunter2".into(),
            },
        }
    }

    #[test]
    fn create_list_update_and_secrets_stay_hidden() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("domain-admin")).unwrap();
        let rows = c.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::Password);
        assert_eq!(rows[0].used_by, 0);
        assert!(!format!("{rows:?}").contains("hunter2"));

        c.update_credential(
            id.clone(),
            CredentialUpdate {
                name: Some("admin".into()),
                username: None,
                domain: None,
                clear_domain: true,
                secret: None,
                kind: None,
            },
        )
        .unwrap();
        let row = c.credentials().unwrap().remove(0);
        assert_eq!(row.name, "admin");
        assert_eq!(row.domain, None);
        assert_eq!(row.username, "admin");
    }

    fn retype(c: &HaloCore, id: &str, kind: CredKindTag) -> Result<(), HaloError> {
        c.update_credential(
            id.to_owned(),
            CredentialUpdate {
                name: None,
                username: None,
                domain: None,
                clear_domain: false,
                secret: None,
                kind: Some(kind),
            },
        )
    }

    fn stored(c: &HaloCore, id: &str) -> CredentialSecret {
        let id: Uuid = id.parse().unwrap();
        c.read(|_, creds| Ok(creds[&id].secret.clone())).unwrap()
    }

    #[test]
    fn an_api_token_is_created_listed_and_its_secret_hidden() {
        let (_d, c) = unlocked_test_core();
        let id = c
            .create_credential(CredentialInput {
                name: "pve".into(),
                username: "halo@pve!console".into(),
                domain: Some("CORP".into()),
                secret: SecretInput::ApiToken {
                    secret: "token-secret".into(),
                },
            })
            .unwrap();
        let rows = c.credentials().unwrap();
        assert_eq!(rows[0].kind, CredKindTag::ApiToken);
        assert_eq!(rows[0].domain, None);
        assert_eq!(rows[0].username, "halo@pve!console");
        assert!(!format!("{rows:?}").contains("token-secret"));
        assert!(matches!(stored(&c, &id),
            CredentialSecret::ApiToken { secret } if secret.expose() == "token-secret"));

        let empty = c.create_credential(CredentialInput {
            name: "pve".into(),
            username: "halo@pve!console".into(),
            domain: None,
            secret: SecretInput::ApiToken {
                secret: String::new(),
            },
        });
        assert_eq!(kind(empty), ErrorKind::Invalid);
    }

    #[test]
    fn a_password_becomes_an_api_token_and_back_keeping_its_secret() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("pve")).unwrap();
        retype(&c, &id, CredKindTag::ApiToken).unwrap();
        assert_eq!(c.credentials().unwrap()[0].kind, CredKindTag::ApiToken);
        assert!(matches!(stored(&c, &id),
            CredentialSecret::ApiToken { secret } if secret.expose() == "hunter2"));

        assert_eq!(c.credentials().unwrap()[0].domain, None);
        retype(&c, &id, CredKindTag::Password).unwrap();
        assert!(matches!(stored(&c, &id),
            CredentialSecret::Password { password } if password.expose() == "hunter2"));
    }

    #[test]
    fn token_edits_cannot_restore_an_irrelevant_domain() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("pve")).unwrap();
        retype(&c, &id, CredKindTag::ApiToken).unwrap();
        c.update_credential(
            id,
            CredentialUpdate {
                name: None,
                username: None,
                domain: Some("CORP".into()),
                clear_domain: false,
                secret: None,
                kind: None,
            },
        )
        .unwrap();
        assert_eq!(c.credentials().unwrap()[0].domain, None);
    }

    #[test]
    fn a_key_needs_a_new_secret_to_change_type() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("p")).unwrap();
        assert_eq!(
            kind(retype(&c, &id, CredKindTag::SshKey)),
            ErrorKind::Invalid
        );
        // A new secret wins over the type: the secret sets the type.
        c.update_credential(
            id.clone(),
            CredentialUpdate {
                name: None,
                username: None,
                domain: None,
                clear_domain: false,
                secret: Some(SecretInput::ApiToken {
                    secret: "new".into(),
                }),
                kind: Some(CredKindTag::Password),
            },
        )
        .unwrap();
        assert!(matches!(stored(&c, &id), CredentialSecret::ApiToken { .. }));
        assert_eq!(
            kind(retype(&c, &id, CredKindTag::SshKey)),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn delete_is_refused_while_in_use() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("k")).unwrap();
        let host = c
            .create_host(
                None,
                "db01".into(),
                "db".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        c.set_credential(
            Target::Node { id: host.clone() },
            CredChoice::Saved { id: id.clone() },
        )
        .unwrap();
        assert_eq!(c.credentials().unwrap()[0].used_by, 1);
        assert_eq!(c.credential_users(id.clone()).unwrap()[0].name, "db01");
        let err = c.delete_credential(id.clone()).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InUse);
        assert!(err.to_string().contains("db01"));
        c.set_credential(Target::Node { id: host }, CredChoice::Inherit)
            .unwrap();
        c.delete_credential(id.clone()).unwrap();
        assert!(c.credentials().unwrap().is_empty());
        assert_eq!(kind(c.delete_credential(id)), ErrorKind::NotFound);
    }

    #[test]
    fn pikvm_folder_defaults_block_deletion_and_token_reuse() {
        let (_d, core) = unlocked_test_core();
        let id = core.create_credential(password("shared")).unwrap();
        let folder = core
            .create_folder(None, "Lab".into(), Position::End)
            .unwrap();
        let choice = CredChoice::Saved { id: id.clone() };
        core.set_credential(
            Target::FolderProtocol {
                id: folder,
                protocol: ProtocolTag::PiKvm,
            },
            choice.clone(),
        )
        .unwrap();
        assert_eq!(core.credentials().unwrap()[0].used_by, 1);
        assert_eq!(core.credential_users(id.clone()).unwrap()[0].name, "Lab");
        assert_eq!(kind(core.delete_credential(id.clone())), ErrorKind::InUse);

        let host = core
            .create_host(
                None,
                "pve".into(),
                "pve".into(),
                vec![ProtocolTag::Proxmox],
                Position::End,
            )
            .unwrap();
        core.set_credential(Target::Node { id: host.clone() }, choice)
            .unwrap();
        let host = parse_id(&host).unwrap();
        core.read(|tree, _| {
            let endpoint = tree
                .get(host)
                .unwrap()
                .as_host()
                .unwrap()
                .endpoints
                .values()
                .next()
                .unwrap();
            assert!(!exclusive_to(tree, parse_id(&id)?, host, endpoint.id));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn trashed_users_still_block_delete_until_the_trash_is_emptied() {
        let (_d, c) = unlocked_test_core();
        let id = c.create_credential(password("k")).unwrap();
        let host = c
            .create_host(
                None,
                "db01".into(),
                "db".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        c.set_credential(
            Target::Node { id: host.clone() },
            CredChoice::Saved { id: id.clone() },
        )
        .unwrap();
        c.trash_nodes(vec![host]).unwrap();
        assert_eq!(c.credentials().unwrap()[0].used_by, 1);
        assert_eq!(c.credential_users(id.clone()).unwrap().len(), 1);
        let err = c.delete_credential(id.clone()).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InUse);
        assert!(err.to_string().contains("db01"));
        assert!(err.to_string().contains("empty the Trash"));
        assert_eq!(c.empty_trash().unwrap(), 1);
        assert_eq!(c.credentials().unwrap()[0].used_by, 0);
        c.delete_credential(id).unwrap();
        assert!(c.credentials().unwrap().is_empty());
    }

    #[test]
    fn validation_and_persistence() {
        let (_d, c) = unlocked_test_core();
        let bad_key = CredentialInput {
            name: "k".into(),
            username: "root".into(),
            domain: None,
            secret: SecretInput::SshKey {
                private_key: "not a key".into(),
                passphrase: None,
            },
        };
        assert_eq!(kind(c.create_credential(bad_key)), ErrorKind::InvalidKey);
        let empty = CredentialInput {
            secret: SecretInput::Password {
                password: String::new(),
            },
            ..password("x")
        };
        assert_eq!(kind(c.create_credential(empty)), ErrorKind::Invalid);
        let key = CredentialInput {
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: SecretInput::SshKey {
                private_key: halo_proto_ssh::generate_ed25519("test").to_string(),
                passphrase: Some("pp".into()),
            },
        };
        c.create_credential(key).unwrap();
        c.lock();
        c.unlock_with_passphrase("pw".into()).unwrap();
        let rows = c.credentials().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, CredKindTag::SshKey);
    }

    #[test]
    fn secret_input_debug_is_redacted() {
        let s = SecretInput::Password {
            password: "hunter2".into(),
        };
        assert!(!format!("{s:?}").contains("hunter2"));
    }
    #[test]
    fn create_validates_encrypted_keys_and_passphrases() {
        let (_d, c) = unlocked_test_core();
        let key = include_str!("../../proto-ssh/tests/fixtures/ed25519_enc");
        for (text, pass, expected) in [
            (
                "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----",
                None,
                Some(ErrorKind::InvalidKey),
            ),
            (key, None, Some(ErrorKind::WrongKeyPassphrase)),
            (key, Some("wrong"), Some(ErrorKind::WrongKeyPassphrase)),
            (key, Some("fixture-pass"), None),
        ] {
            let result = c.create_credential(CredentialInput {
                name: "key".into(),
                username: "root".into(),
                domain: None,
                secret: SecretInput::SshKey {
                    private_key: text.into(),
                    passphrase: pass.map(str::to_owned),
                },
            });
            assert_eq!(result.err().map(|e| e.kind()), expected);
        }
    }
}

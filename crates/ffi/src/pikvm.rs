//! The vault as a GL.iNet / PiKVM session sees it: the connection's settings
//! and web login, pinned certificates, and saving what the user typed, plus
//! the check the app runs before it types the clipboard.

use std::sync::{Arc, Weak};

use halo_core_model::{CredRef, EffectiveSettings, Protocol, Tree};
use halo_proto_pikvm::input::{normalize_newlines, untypable};
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer};
use uuid::Uuid;

use crate::error::HaloError;
use crate::graphical::vnc_credential;
use crate::halo_core::{ChangeSet, Creds, HaloCore};
use crate::rdp::{find_pin, store_pin};
use crate::session::{env_error, is_password, openable, own_credential, save_typed};

/// Resolves one GL.iNet / PiKVM connection. Runs under the core lock. Like
/// RDP, the web login is the resolved credential, inherited or not.
pub(crate) fn resolve_pikvm(
    tree: &Tree,
    credentials: &Creds<'_>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<hs::PiKvmTarget, HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let EffectiveSettings::PiKvm(p) = &eff.settings else {
        return Err(HaloError::invalid(
            "This isn't a GL.iNet / PiKVM connection.",
        ));
    };
    let credential = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id).and_then(vnc_credential),
        _ => None,
    }
    .or_else(|| credentials.overlay(host).as_ref().and_then(vnc_credential));
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    Ok(hs::PiKvmTarget {
        host: address,
        port: eff.port.value,
        view_only: p.view_only.value,
        credential,
        save: SaveOffer {
            can_save: true,
            replaces: is_password(own),
        },
    })
}

pub(crate) struct PiKvmEnv {
    pub(crate) core: Weak<HaloCore>,
    pub(crate) host: Uuid,
    pub(crate) endpoint: Uuid,
}

impl PiKvmEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

impl hs::PiKvmEnvironment for PiKvmEnv {
    fn resolve(&self) -> Result<hs::PiKvmTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_pikvm(tree, creds, self.host, self.endpoint))
            .map_err(env_error)
    }

    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
        find_pin(&*self.core()?, host, port, Protocol::PiKvm).map_err(env_error)
    }

    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
        store_pin(&*self.core()?, Protocol::PiKvm, host, port, cert).map_err(env_error)
    }

    fn save_typed(&self, typed: &hs::PiKvmCredential) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = Typed::Password {
            username: typed.username.clone(),
            password: typed.password.clone(),
        };
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed(repo, tree, credentials, host, endpoint, true, typed, now)?;
                Ok((
                    (),
                    ChangeSet {
                        nodes: vec![host.to_string()],
                        credentials: true,
                        ..ChangeSet::default()
                    },
                ))
            })
            .map_err(env_error)
    }
}

/// The characters of `text` a GL.iNet / PiKVM can't type (anything but
/// printable ASCII, line breaks and tabs), each once as a one-character
/// string, in order of first appearance. The app lists them before it types
/// the clipboard; typing skips them.
#[uniffi::export]
pub fn pikvm_untypable_characters(text: String) -> Vec<String> {
    untypable(&normalize_newlines(&text))
        .into_iter()
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use halo_core_model::{
        Credential, CredentialSecret, Endpoint, Inheritable, Node, ProtocolSettings, SecretText,
    };

    use super::*;
    use crate::halo_core::unlocked_test_core;

    fn password(name: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "admin".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(name),
            },
        }
    }

    /// A host with one PiKVM connection; `credential` is set on the host.
    fn add_kvm(core: &HaloCore, credential: Option<Credential>) -> (Uuid, Uuid) {
        core.write(move |repo, tree, creds, now| {
            let mut node = Node::new_host("kvm", None, "a", " 192.168.8.2 ");
            let host = node.as_host_mut().unwrap();
            if let Some(c) = credential {
                repo.save_credential(&c, now).unwrap();
                host.credential = CredRef::Saved(c.id);
                creds.insert(c.id, c);
            }
            let endpoint = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::PiKvm,
            )));
            repo.save_node(&node, now).unwrap();
            let ids = (node.id, endpoint);
            tree.upsert(node);
            Ok((ids, ChangeSet::default()))
        })
        .unwrap()
    }

    #[test]
    fn a_connection_resolves_with_its_inherited_login() {
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_kvm(&core, Some(password("s3cret")));
        let target = core
            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
            .unwrap();
        assert_eq!((target.host.as_str(), target.port), ("192.168.8.2", 443));
        assert!(!target.view_only);
        let login = target.credential.unwrap();
        assert_eq!(
            (login.username.as_str(), login.password.as_str()),
            ("admin", "s3cret")
        );
        assert!(target.save.can_save && target.save.replaces);
    }

    #[test]
    fn view_only_and_a_missing_login_resolve_too() {
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_kvm(&core, None);
        core.write(|repo, tree, _creds, now| {
            let mut node = tree.get(host).unwrap().clone();
            let h = node.as_host_mut().unwrap();
            let ProtocolSettings::PiKvm(settings) =
                &mut h.endpoints.get_mut(&endpoint).unwrap().settings
            else {
                panic!("not a PiKVM connection");
            };
            settings.view_only = Inheritable::Value(true);
            repo.save_node(&node, now).unwrap();
            tree.upsert(node);
            Ok(((), ChangeSet::default()))
        })
        .unwrap();
        let target = core
            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
            .unwrap();
        assert!(target.view_only);
        assert!(target.credential.is_none());
        assert!(!target.save.replaces);
    }

    #[test]
    fn another_protocol_is_not_a_pikvm_connection() {
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = core
            .write(move |repo, tree, _creds, now| {
                let mut node = Node::new_host("pc", None, "a", "pc");
                let endpoint = node
                    .as_host_mut()
                    .unwrap()
                    .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
                repo.save_node(&node, now).unwrap();
                let ids = (node.id, endpoint);
                tree.upsert(node);
                Ok((ids, ChangeSet::default()))
            })
            .unwrap();
        let err = core
            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
            .unwrap_err();
        assert_eq!(err.to_string(), "This isn't a GL.iNet / PiKVM connection.");
    }

    #[test]
    fn untypable_characters_come_back_once_each_in_order() {
        assert_eq!(
            pikvm_untypable_characters("caf\u{e9}\r\n\u{1f600} \u{e9}\u{4e2d}".into()),
            ["\u{e9}", "\u{1f600}", "\u{4e2d}"]
        );
        assert!(pikvm_untypable_characters("plain\ttext\r\nlines".into()).is_empty());
    }
}

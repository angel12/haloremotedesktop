//! The vault as a Proxmox session sees it (its settings, token, pinned
//! certificate and what the user typed), plus the guest list the inspector's
//! picker shows and the certificate it offers to trust.

// The certificate details travel inside the error, so the app can show them;
// boxing them would change the Swift API.
#![allow(clippy::result_large_err)]

use std::sync::{Arc, Weak};
use std::time::Duration;

use halo_core_model::{
    CredRef, Credential, CredentialSecret, EffectiveSettings, GuestKind, Node, Protocol,
    ProtocolSettings, Tree,
};
use halo_proto_proxmox::model::{GuestState, Kind};
use halo_proto_proxmox::{tls, Api, ApiToken, ProxmoxError};
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{ChangeSet, Creds, HaloCore};
use crate::inspector::GuestKindRecord;
use crate::rdp::{find_pin, store_pin};
use crate::session::{
    env_error, host_of, is_password, is_token, openable, own_credential, save_typed_as, GuestPower,
    NetworkKind,
};
use crate::tree::{parse_id, update_node};

/// How long the guest list waits for the server to answer a connection.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

/// What the user can do to a running guest from the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PowerActionRecord {
    Start,
    Reboot,
    Shutdown,
    Reset,
    Stop,
}

impl From<PowerActionRecord> for hs::PowerAction {
    fn from(a: PowerActionRecord) -> Self {
        match a {
            PowerActionRecord::Start => Self::Start,
            PowerActionRecord::Reboot => Self::Reboot,
            PowerActionRecord::Shutdown => Self::Shutdown,
            PowerActionRecord::Reset => Self::Reset,
            PowerActionRecord::Stop => Self::Stop,
        }
    }
}

/// One guest in the picker. `name` is display only.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GuestSummaryRecord {
    pub node: String,
    pub vmid: u32,
    pub kind: GuestKindRecord,
    pub name: Option<String>,
    pub state: GuestPower,
}

/// A server certificate the user is asked about. Times are Unix ms.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerCertificate {
    pub host: String,
    pub port: u16,
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
    pub not_before_ms: i64,
    pub not_after_ms: i64,
    pub trusted_by_system: bool,
    pub name_matches: bool,
}

/// Why the guest list couldn't be had. The list never asks the user anything;
/// the app answers each case itself and calls again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ProxmoxListError {
    #[error("The vault is locked.")]
    Locked,
    #[error("That item no longer exists.")]
    NotFound,
    /// The connection has no API token to list with.
    #[error("There is no API token for this server.")]
    NoGuestToken,
    /// No certificate is pinned and the system doesn't vouch for this one.
    /// `trust_proxmox_certificate` pins it, once the user agrees.
    #[error("Halo doesn't know this server's certificate yet.")]
    Untrusted { certificate: ServerCertificate },
    /// The server's certificate isn't the pinned one.
    #[error("This server's certificate has changed.")]
    CertificateChanged {
        certificate: ServerCertificate,
        old_sha256: String,
        old_not_after_ms: i64,
    },
    #[error("The API token was rejected.")]
    TokenRejected,
    #[error("{message}")]
    Forbidden { message: String },
    #[error("Couldn't reach the server.")]
    Network { kind: NetworkKind },
    #[error("{message}")]
    Other { message: String },
}

fn other(message: impl Into<String>) -> ProxmoxListError {
    ProxmoxListError::Other {
        message: message.into(),
    }
}

impl From<HaloError> for ProxmoxListError {
    fn from(e: HaloError) -> Self {
        match e.kind() {
            ErrorKind::Locked => Self::Locked,
            ErrorKind::NotFound => Self::NotFound,
            _ => other(e.to_string()),
        }
    }
}

fn kind_of(k: GuestKind) -> Kind {
    match k {
        GuestKind::Qemu => Kind::Qemu,
        GuestKind::Lxc => Kind::Lxc,
    }
}

fn api_token(c: &Credential) -> Option<ApiToken> {
    match &c.secret {
        // The token id is the credential's user name.
        CredentialSecret::ApiToken { secret } => {
            Some(ApiToken::new(c.username.clone(), secret.expose()))
        }
        // Tokens saved before the API token type were passwords.
        CredentialSecret::Password { password } => {
            Some(ApiToken::new(c.username.clone(), password.expose()))
        }
        CredentialSecret::SshKey { .. } => None,
    }
}

/// Resolves one Proxmox connection. Runs under the core lock. Like RDP, the
/// token is the resolved credential, inherited or not.
pub(crate) fn resolve_proxmox(
    tree: &Tree,
    credentials: &Creds<'_>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<hs::ProxmoxTarget, HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let EffectiveSettings::Proxmox(p) = &eff.settings else {
        return Err(HaloError::invalid("This isn't a Proxmox connection."));
    };
    let token = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id).and_then(api_token),
        _ => None,
    }
    .or_else(|| credentials.overlay(host).as_ref().and_then(api_token));
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    Ok(hs::ProxmoxTarget {
        host: address,
        port: eff.port.value,
        guest: p.guest.as_ref().map(|g| hs::ProxmoxGuestTarget {
            guest: hs::GuestRef {
                node: g.node.clone(),
                vmid: g.vmid,
                kind: kind_of(g.kind),
            },
            name: g.name.clone(),
        }),
        token,
        view_only: p.console.view_only.value,
        save: SaveOffer {
            can_save: true,
            replaces: own.is_some_and(|c| {
                (is_password(Some(c)) || is_token(Some(c)))
                    && crate::credentials::exclusive_to(tree, c.id, host, endpoint)
            }),
        },
    })
}

pub(crate) struct ProxmoxEnv {
    pub(crate) core: Weak<HaloCore>,
    pub(crate) host: Uuid,
    pub(crate) endpoint: Uuid,
}

impl ProxmoxEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

impl hs::ProxmoxEnvironment for ProxmoxEnv {
    fn resolve(&self) -> Result<hs::ProxmoxTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_proxmox(tree, creds, self.host, self.endpoint))
            .map_err(env_error)
    }

    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
        find_pin(&*self.core()?, host, port, Protocol::Proxmox).map_err(env_error)
    }

    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
        store_pin(&*self.core()?, Protocol::Proxmox, host, port, cert).map_err(env_error)
    }

    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = Typed::Password {
            username: typed.id.clone(),
            password: typed.secret.clone(),
        };
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed_as(
                    repo,
                    tree,
                    credentials,
                    host,
                    endpoint,
                    true,
                    typed,
                    true,
                    now,
                )?;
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

    fn guest_moved(&self, from: &hs::GuestRef, to: &hs::GuestRef) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        self.core()?
            .write(move |repo, tree, _, now| {
                // Only the guest this session opened: one the user has since
                // chosen is theirs.
                let still_from = |s: &halo_core_model::ProxmoxSettings| {
                    s.guest.as_ref().is_some_and(|g| {
                        g.node == from.node && g.vmid == from.vmid && kind_of(g.kind) == from.kind
                    })
                };
                let current = tree
                    .get(host)
                    .and_then(Node::as_host)
                    .and_then(|h| h.endpoints.get(&endpoint))
                    .is_some_and(|ep| match &ep.settings {
                        ProtocolSettings::Proxmox(s) => still_from(s),
                        _ => false,
                    });
                if !current {
                    return Ok(((), ChangeSet::default()));
                }
                update_node(repo, tree, host, now, |node| {
                    if let Some(ProtocolSettings::Proxmox(s)) = node
                        .as_host_mut()
                        .and_then(|h| h.endpoints.get_mut(&endpoint))
                        .map(|ep| &mut ep.settings)
                    {
                        if let Some(g) = s.guest.as_mut() {
                            g.node = to.node.clone();
                        }
                    }
                    Ok(())
                })?;
                Ok((
                    (),
                    ChangeSet {
                        nodes: vec![host.to_string()],
                        ..ChangeSet::default()
                    },
                ))
            })
            .map_err(env_error)
    }
}

fn details(host: &str, port: u16, c: &hs::CertInfo) -> ServerCertificate {
    ServerCertificate {
        host: host.to_owned(),
        port,
        sha256: c.sha256.clone(),
        subject: c.subject.clone(),
        issuer: c.issuer.clone(),
        not_before_ms: c.not_before_ms,
        not_after_ms: c.not_after_ms,
        trusted_by_system: c.trusted_by_system,
        name_matches: c.name_matches,
    }
}

fn list_error(e: ProxmoxError) -> ProxmoxListError {
    let network = |kind| ProxmoxListError::Network { kind };
    match e {
        ProxmoxError::Dns => network(NetworkKind::Dns),
        ProxmoxError::Refused => network(NetworkKind::Refused),
        ProxmoxError::Timeout => network(NetworkKind::Timeout),
        ProxmoxError::Unreachable => network(NetworkKind::Unreachable),
        ProxmoxError::Lost => network(NetworkKind::Lost),
        ProxmoxError::Unauthorized => ProxmoxListError::TokenRejected,
        ProxmoxError::Forbidden(message) => ProxmoxListError::Forbidden { message },
        ProxmoxError::CertChanged => {
            other("The server's certificate changed while Halo was asking. Try again.")
        }
        ProxmoxError::TooOld => other("This Proxmox VE is too old for Halo's console."),
        ProxmoxError::NoSuchGuest => other("Proxmox couldn't find that."),
        ProxmoxError::Server(message) => other(message),
        ProxmoxError::Protocol(_) => other("Proxmox sent a reply Halo couldn't read."),
    }
}

fn summary(g: halo_proto_proxmox::model::GuestSummary) -> GuestSummaryRecord {
    GuestSummaryRecord {
        node: g.node,
        vmid: g.vmid,
        kind: match g.kind {
            Kind::Qemu => GuestKindRecord::Qemu,
            Kind::Lxc => GuestKindRecord::Lxc,
        },
        name: g.name,
        state: match g.state {
            GuestState::Running => GuestPower::Running,
            GuestState::Stopped => GuestPower::Stopped,
            GuestState::Paused => GuestPower::Paused,
            GuestState::Other(_) => GuestPower::Unknown,
        },
    }
}

/// The endpoint's server address and token, before anything is sent.
fn resolve_server(
    core: &HaloCore,
    endpoint_id: &str,
) -> Result<hs::ProxmoxTarget, ProxmoxListError> {
    let endpoint = parse_id(endpoint_id)?;
    Ok(core.read(|tree, creds| {
        let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
        resolve_proxmox(tree, creds, host, endpoint)
    })?)
}

async fn list_guests(
    core: Arc<HaloCore>,
    endpoint_id: String,
) -> Result<Vec<GuestSummaryRecord>, ProxmoxListError> {
    let target = resolve_server(&core, &endpoint_id)?;
    let Some(token) = target.token else {
        return Err(ProxmoxListError::NoGuestToken);
    };
    let (host, port) = (target.host, target.port);
    let (tls, cert, presented) = tls::open_presented(&host, port, LIST_TIMEOUT, None)
        .await
        .map_err(list_error)?;
    drop(tls);
    core.proxmox_seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((host.clone(), port), cert.clone());
    // The session's order: a pin match goes ahead; so does a certificate the
    // system trusts for this name; otherwise a different pin is a change, and
    // no pin is an untrusted certificate.
    let pin = find_pin(&core, &host, port, Protocol::Proxmox)?;
    if !matches!(&pin, Some(pin) if pin.sha256 == cert.sha256) {
        // A CA-authorized renewal supersedes an old manual pin for this attempt.
        // Keep the manual pin unchanged; subsequent requests bind to the new fingerprint.
        let trusted_by_system = tls::check_system_trust(&presented, &host).await;
        if !(trusted_by_system && cert.name_matches) {
            let mut certificate = details(&host, port, &cert);
            certificate.trusted_by_system = trusted_by_system;
            return Err(match pin {
                Some(pin) => ProxmoxListError::CertificateChanged {
                    certificate,
                    old_sha256: pin.sha256,
                    old_not_after_ms: pin.not_after_ms,
                },
                None => ProxmoxListError::Untrusted { certificate },
            });
        }
    }
    let guests = Api::new(&host, port, token, cert.sha256)
        .list_guests()
        .await
        .map_err(list_error)?;
    Ok(guests.into_iter().map(summary).collect())
}

#[uniffi::export]
impl HaloCore {
    /// The cluster's guests, for the inspector's picker. Never asks the user
    /// anything: a missing token or an unknown or changed certificate comes
    /// back as an error the app answers, then calls again.
    pub async fn list_proxmox_guests(
        self: Arc<Self>,
        endpoint_id: String,
    ) -> Result<Vec<GuestSummaryRecord>, ProxmoxListError> {
        let runtime = self.session_manager()?.runtime().clone();
        runtime
            .spawn(list_guests(self, endpoint_id))
            .await
            .map_err(|_| other("Halo couldn't ask the server."))?
    }

    /// Pins the certificate the last `list_proxmox_guests` saw for this
    /// connection's server, if `sha256` is that certificate's fingerprint.
    pub fn trust_proxmox_certificate(
        &self,
        endpoint_id: String,
        sha256: String,
    ) -> Result<(), HaloError> {
        let target = resolve_server(self, &endpoint_id).map_err(|e| match e {
            ProxmoxListError::Locked => HaloError::locked(),
            ProxmoxListError::NotFound => HaloError::not_found(),
            ProxmoxListError::Other { message } => HaloError::invalid(&message),
            e => HaloError::invalid(&e.to_string()),
        })?;
        let seen = self
            .proxmox_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(target.host.clone(), target.port))
            .cloned();
        match seen {
            Some(cert) if cert.sha256.eq_ignore_ascii_case(&sha256) => {
                store_pin(self, Protocol::Proxmox, &target.host, target.port, &cert)
            }
            _ => Err(HaloError::invalid(
                "That isn't the certificate Halo saw from this server. Check again.",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use halo_core_model::{Endpoint, Inheritable, Node, ProtocolSettings, SecretText};
    use halo_proxmox_testserver::{Script, Step, TestPveServer};

    use super::*;
    use crate::graphical::{GraphicalOpen, GraphicalSession};
    use crate::halo_core::unlocked_test_core;
    use crate::session::{SessionEvent, SessionState};

    fn token(id: &str, secret: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: "pve".into(),
            username: id.into(),
            domain: None,
            secret: CredentialSecret::ApiToken {
                secret: SecretText::new(secret),
            },
        }
    }

    #[test]
    fn a_token_saved_as_a_password_still_resolves() {
        let (_d, core) = unlocked_test_core();
        let mut old = token("halo@pve!test", "s3cret");
        old.secret = CredentialSecret::Password {
            password: SecretText::new("s3cret"),
        };
        let (host, endpoint) = add_pve(&core, 8006, Some(old));
        let target = core
            .read(|tree, creds| resolve_proxmox(tree, creds, host, endpoint))
            .unwrap();
        let t = target.token.unwrap();
        assert_eq!(
            (t.id.as_str(), t.secret.as_str()),
            ("halo@pve!test", "s3cret")
        );
        assert!(target.save.replaces);
    }

    /// A host at 127.0.0.1:`port` with one Proxmox connection.
    fn add_pve(core: &HaloCore, port: u16, credential: Option<Credential>) -> (Uuid, Uuid) {
        core.write(move |repo, tree, creds, now| {
            let mut node = Node::new_host("pve", None, "a", "127.0.0.1");
            let host = node.as_host_mut().unwrap();
            if let Some(c) = credential {
                repo.save_credential(&c, now).unwrap();
                host.credential = CredRef::Saved(c.id);
                creds.insert(c.id, c);
            }
            let mut ep = Endpoint::new(ProtocolSettings::new_default(Protocol::Proxmox));
            ep.port = Inheritable::Value(port);
            let endpoint = host.add_endpoint(ep);
            repo.save_node(&node, now).unwrap();
            let ids = (node.id, endpoint);
            tree.upsert(node);
            Ok((ids, ChangeSet::default()))
        })
        .unwrap()
    }

    #[test]
    fn saving_tokens_only_reuses_exclusive_credentials() {
        // One host slot can feed multiple connections; multiple slots on a
        // single node also count as sharing, even if one overrides the other.
        for sharing in [
            "exclusive",
            "endpoint",
            "explicit_sibling",
            "sibling",
            "other_host",
            "two_slots",
            "folder",
            "trash",
        ] {
            let (_d, core) = unlocked_test_core();
            let original = Credential {
                id: Uuid::new_v4(),
                name: "old".into(),
                username: "old-user".into(),
                domain: Some("CORP".into()),
                secret: CredentialSecret::Password {
                    password: SecretText::new("old-secret"),
                },
            };
            let (host, endpoint) = add_pve(&core, 8006, Some(original.clone()));
            core.write(|repo, tree, creds, now| {
                let mut node = tree.get(host).unwrap().clone();
                match sharing {
                    "endpoint" | "explicit_sibling" => {
                        let h = node.as_host_mut().unwrap();
                        h.credential = CredRef::None;
                        h.endpoints.get_mut(&endpoint).unwrap().credential =
                            CredRef::Saved(original.id);
                        if sharing == "explicit_sibling" {
                            let mut sibling =
                                Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp));
                            sibling.credential = CredRef::Saved(original.id);
                            h.add_endpoint(sibling);
                        }
                    }
                    "sibling" => {
                        node.as_host_mut().unwrap().add_endpoint(Endpoint::new(
                            ProtocolSettings::new_default(Protocol::Ssh),
                        ));
                    }
                    "two_slots" => {
                        node.as_host_mut()
                            .unwrap()
                            .endpoints
                            .get_mut(&endpoint)
                            .unwrap()
                            .credential = CredRef::Saved(original.id);
                    }
                    "other_host" | "trash" => {
                        let mut other = Node::new_host("other", None, "b", "other");
                        other.as_host_mut().unwrap().credential = CredRef::Saved(original.id);
                        other.as_host_mut().unwrap().add_endpoint(Endpoint::new(
                            ProtocolSettings::new_default(Protocol::Vnc),
                        ));
                        if sharing == "trash" {
                            other.deleted_at = Some(now);
                        }
                        repo.save_node(&other, now).unwrap();
                        tree.upsert(other);
                    }
                    "folder" => {
                        let mut folder = Node::new_folder("defaults", None, "c");
                        folder.as_folder_mut().unwrap().defaults.proxmox.credential =
                            CredRef::Saved(original.id);
                        repo.save_node(&folder, now).unwrap();
                        tree.upsert(folder);
                    }
                    _ => {}
                }
                repo.save_node(&node, now).unwrap();
                tree.upsert(node);
                assert_eq!(
                    resolve_proxmox(tree, &Creds::of(creds), host, endpoint)?
                        .save
                        .replaces,
                    matches!(sharing, "exclusive" | "endpoint"),
                    "{sharing}"
                );
                save_typed_as(
                    repo,
                    tree,
                    creds,
                    host,
                    endpoint,
                    true,
                    Typed::Password {
                        username: "new@pve!token".into(),
                        password: "new-secret".to_owned().into(),
                    },
                    true,
                    now,
                )?;
                let id = match tree.resolve(host, endpoint).unwrap().credential.value {
                    CredRef::Saved(id) => id,
                    _ => panic!("missing saved credential"),
                };
                assert_eq!(
                    id == original.id,
                    matches!(sharing, "exclusive" | "endpoint"),
                    "{sharing}"
                );
                assert_eq!(creds[&id].domain, None);
                assert!(matches!(&creds[&id].secret,
                    CredentialSecret::ApiToken { secret } if secret.expose() == "new-secret"));
                if !matches!(sharing, "exclusive" | "endpoint") {
                    assert_eq!(creds[&original.id], original, "{sharing}");
                    assert_eq!(
                        tree.get(host).unwrap().as_host().unwrap().credential,
                        if sharing == "explicit_sibling" {
                            CredRef::None
                        } else {
                            CredRef::Saved(original.id)
                        }
                    );
                    assert_eq!(
                        tree.get(host).unwrap().as_host().unwrap().endpoints[&endpoint].credential,
                        CredRef::Saved(id)
                    );
                }
                Ok(((), ChangeSet::default()))
            })
            .unwrap();
        }
    }

    #[test]
    fn the_resolved_credential_is_the_token() {
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_pve(&core, 8006, Some(token("halo@pve!test", "s3cret")));
        let target = core
            .read(|tree, creds| resolve_proxmox(tree, creds, host, endpoint))
            .unwrap();
        let t = target.token.unwrap();
        assert_eq!(
            (t.id.as_str(), t.secret.as_str()),
            ("halo@pve!test", "s3cret")
        );
        assert_eq!((target.port, target.host.as_str()), (8006, "127.0.0.1"));
        assert!(target.guest.is_none());
        let (_, bare) = add_pve(&core, 8006, None);
        let host = core
            .read(|tree, _| Ok(host_of(tree, bare).unwrap()))
            .unwrap();
        let target = core
            .read(|tree, creds| resolve_proxmox(tree, creds, host, bare))
            .unwrap();
        assert!(target.token.is_none());
    }

    #[test]
    fn power_actions_map_one_to_one() {
        use hs::PowerAction as P;
        assert_eq!(P::from(PowerActionRecord::Start), P::Start);
        assert_eq!(P::from(PowerActionRecord::Reboot), P::Reboot);
        assert_eq!(P::from(PowerActionRecord::Shutdown), P::Shutdown);
        assert_eq!(P::from(PowerActionRecord::Reset), P::Reset);
        assert_eq!(P::from(PowerActionRecord::Stop), P::Stop);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_token_the_list_says_so_before_any_network() {
        let (_d, core) = unlocked_test_core();
        let (_, endpoint) = add_pve(&core, 1, None);
        let err = core
            .clone()
            .list_proxmox_guests(endpoint.to_string())
            .await
            .unwrap_err();
        assert_eq!(err, ProxmoxListError::NoGuestToken);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_certificate_is_offered_then_pinned_and_the_list_works() {
        let server = TestPveServer::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let (_, endpoint) = add_pve(
            &core,
            server.port(),
            Some(token("halo@pve!test", "halo-test-secret")),
        );
        let id = endpoint.to_string();
        let ProxmoxListError::Untrusted { certificate } = core
            .clone()
            .list_proxmox_guests(id.clone())
            .await
            .unwrap_err()
        else {
            panic!("expected Untrusted");
        };
        assert_eq!(certificate.sha256, server.certificate_fingerprint());
        assert_eq!(certificate.port, server.port());
        assert!(
            server.requests().is_empty(),
            "nothing is sent to an untrusted server"
        );

        // Only the certificate this core saw can be pinned.
        let err = core
            .trust_proxmox_certificate(id.clone(), "00:11".into())
            .unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::Invalid);
        assert!(core
            .with_repo(|repo, now| repo
                .find_pinned_cert("127.0.0.1", server.port(), Protocol::Proxmox, now)
                .map_err(HaloError::from_repo))
            .unwrap()
            .is_none());

        core.trust_proxmox_certificate(id.clone(), certificate.sha256.clone())
            .unwrap();
        let guests = core.clone().list_proxmox_guests(id.clone()).await.unwrap();
        let web = guests.iter().find(|g| g.vmid == 100).unwrap();
        assert_eq!(
            (web.node.as_str(), web.kind, web.name.as_deref(), web.state),
            (
                "pve1",
                GuestKindRecord::Qemu,
                Some("web-01"),
                GuestPower::Running
            )
        );
        let db = guests.iter().find(|g| g.vmid == 101).unwrap();
        assert_eq!(db.state, GuestPower::Stopped);
        let ct = guests.iter().find(|g| g.vmid == 200).unwrap();
        assert_eq!(ct.kind, GuestKindRecord::Lxc);
        assert_eq!(guests.len(), 3, "templates are left out");

        // The pin is Proxmox's and survives: a rotated certificate is a change.
        server.rotate_cert();
        let ProxmoxListError::CertificateChanged {
            certificate: new,
            old_sha256,
            ..
        } = core.clone().list_proxmox_guests(id).await.unwrap_err()
        else {
            panic!("expected CertificateChanged");
        };
        assert_eq!(old_sha256, certificate.sha256);
        assert_eq!(new.sha256, server.certificate_fingerprint());
        assert_ne!(new.sha256, old_sha256);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn token_and_privilege_failures_and_a_closed_port_have_their_own_errors() {
        let server = TestPveServer::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let (_, wrong) = add_pve(&core, server.port(), Some(token("halo@pve!test", "nope")));
        let id = wrong.to_string();
        let ProxmoxListError::Untrusted { certificate } = core
            .clone()
            .list_proxmox_guests(id.clone())
            .await
            .unwrap_err()
        else {
            panic!("expected Untrusted");
        };
        core.trust_proxmox_certificate(id.clone(), certificate.sha256)
            .unwrap();
        assert_eq!(
            core.clone().list_proxmox_guests(id).await.unwrap_err(),
            ProxmoxListError::TokenRejected
        );

        // A token without rights to list is told so, in Proxmox's words.
        server.update_script(|s| s.fail.push((Step::Resources, 403)));
        let (_, right) = add_pve(
            &core,
            server.port(),
            Some(token("halo@pve!test", "halo-test-secret")),
        );
        let ProxmoxListError::Forbidden { message } = core
            .clone()
            .list_proxmox_guests(right.to_string())
            .await
            .unwrap_err()
        else {
            panic!("expected Forbidden");
        };
        assert!(!message.is_empty());

        // The pin is per host and port, so a refused port is a network error
        // before any certificate is seen.
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let (_, refused) = add_pve(
            &core,
            closed,
            Some(token("halo@pve!test", "halo-test-secret")),
        );
        assert_eq!(
            core.clone()
                .list_proxmox_guests(refused.to_string())
                .await
                .unwrap_err(),
            ProxmoxListError::Network {
                kind: NetworkKind::Refused
            }
        );
    }

    #[test]
    fn trusting_needs_a_certificate_this_core_has_seen() {
        let (_d, core) = unlocked_test_core();
        let (_, endpoint) = add_pve(&core, 8006, Some(token("a@pve!t", "s")));
        let err = core
            .trust_proxmox_certificate(endpoint.to_string(), "AA".into())
            .unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::Invalid);
    }

    fn choose_guest(core: &HaloCore, host: Uuid, endpoint: Uuid, vmid: u32) {
        core.set_proxmox_guest(
            host.to_string(),
            endpoint.to_string(),
            Some(crate::inspector::ProxmoxGuestRecord {
                node: "pve1".into(),
                vmid,
                kind: GuestKindRecord::Qemu,
                name: None,
            }),
        )
        .unwrap();
    }

    #[test]
    fn a_moved_guest_saves_its_new_node_unless_the_user_chose_another() {
        use hs::ProxmoxEnvironment;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_pve(&core, 8006, Some(token("a@pve!t", "s")));
        choose_guest(&core, host, endpoint, 100);
        let env = ProxmoxEnv {
            core: Arc::downgrade(&core),
            host,
            endpoint,
        };
        let at = |node: &str| hs::GuestRef {
            node: node.into(),
            vmid: 100,
            kind: Kind::Qemu,
        };
        let saved_node = || {
            core.proxmox_guest(host.to_string(), endpoint.to_string())
                .unwrap()
                .unwrap()
                .node
        };

        env.guest_moved(&at("pve1"), &at("pve2")).unwrap();
        assert_eq!(saved_node(), "pve2");
        // The session's idea of where it was is stale: the vault is left alone.
        env.guest_moved(&at("pve1"), &at("pve3")).unwrap();
        assert_eq!(saved_node(), "pve2");
        assert_eq!(env.resolve().unwrap().guest.unwrap().guest, at("pve2"));
    }

    fn view() -> GraphicalOpen {
        GraphicalOpen {
            width: 640,
            height: 480,
            scale_percent: 100,
            keyboard_layout: "en-US".into(),
            phone: false,
        }
    }

    /// The next event `pick` wants, within 10 s; others are skipped.
    async fn until<T>(s: &GraphicalSession, mut pick: impl FnMut(SessionEvent) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let e = tokio::time::timeout_at(deadline, s.next_event())
                .await
                .expect("timed out waiting for the expected session event");
            if let SessionEvent::Closed { reason } = e {
                panic!("session closed before the expected event: {reason:?}");
            }
            // timeout_at may still return an immediately ready event past the deadline.
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for the expected session event"
            );
            if let Some(found) = pick(e) {
                return found;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxmox_console_opens_pins_its_certificate_and_follows_power() {
        let server = TestPveServer::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_pve(
            &core,
            server.port(),
            Some(token("halo@pve!test", "halo-test-secret")),
        );
        choose_guest(&core, host, endpoint, 100);
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();

        let (prompt_id, sha256) = until(&s, |e| match e {
            SessionEvent::CertificatePrompt {
                prompt_id, sha256, ..
            } => Some((prompt_id, sha256)),
            _ => None,
        })
        .await;
        assert_eq!(sha256, server.certificate_fingerprint());
        s.answer_trust(prompt_id, true);
        until(&s, |e| {
            matches!(
                e,
                SessionEvent::State {
                    state: SessionState::Connected
                }
            )
            .then_some(())
        })
        .await;
        let pin = find_pin(&core, "127.0.0.1", server.port(), Protocol::Proxmox)
            .unwrap()
            .unwrap();
        assert_eq!(pin.sha256, server.certificate_fingerprint());

        s.power(PowerActionRecord::Shutdown);
        until(&s, |e| {
            matches!(
                e,
                SessionEvent::State {
                    state: SessionState::GuestOff
                }
            )
            .then_some(())
        })
        .await;
        assert_eq!(
            server.power(100),
            Some(halo_proxmox_testserver::Power::Stopped)
        );
        s.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_typed_token_is_saved_as_the_connections_credential() {
        let server = TestPveServer::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_pve(&core, server.port(), None);
        choose_guest(&core, host, endpoint, 100);
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();
        let prompt_id = until(&s, |e| match e {
            SessionEvent::CertificatePrompt { prompt_id, .. } => Some(prompt_id),
            _ => None,
        })
        .await;
        s.answer_trust(prompt_id, true);
        let (prompt_id, kind) = until(&s, |e| match e {
            SessionEvent::CredentialPrompt {
                prompt_id, kind, ..
            } => Some((prompt_id, kind)),
            _ => None,
        })
        .await;
        assert_eq!(
            kind,
            crate::session::CredentialPromptKind::ApiToken { id_hint: None }
        );
        s.answer_credential(
            prompt_id,
            Some(crate::session::CredentialAnswer {
                username: "halo@pve!test".into(),
                secret: "halo-test-secret".into(),
                save: true,
            }),
        );
        until(&s, |e| {
            matches!(
                e,
                SessionEvent::State {
                    state: SessionState::Connected
                }
            )
            .then_some(())
        })
        .await;
        core.read(|tree, creds| {
            let target = resolve_proxmox(tree, creds, host, endpoint)?;
            let t = target.token.expect("the token was saved");
            assert_eq!(
                (t.id.as_str(), t.secret.as_str()),
                ("halo@pve!test", "halo-test-secret")
            );
            assert!(creds
                .values()
                .all(|c| matches!(c.secret, CredentialSecret::ApiToken { .. })));
            Ok(())
        })
        .unwrap();
        s.close();
    }
    #[tokio::test]
    async fn locked_and_missing_endpoints_keep_actionable_errors() {
        let (_d, core) = unlocked_test_core();
        let missing = Uuid::new_v4().to_string();
        assert_eq!(
            core.clone()
                .list_proxmox_guests(missing.clone())
                .await
                .unwrap_err(),
            ProxmoxListError::NotFound
        );
        assert_eq!(
            core.trust_proxmox_certificate(missing.clone(), "AA".into())
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
        core.lock();
        assert_eq!(
            core.clone()
                .list_proxmox_guests(missing.clone())
                .await
                .unwrap_err(),
            ProxmoxListError::Locked
        );
        assert_eq!(
            core.trust_proxmox_certificate(missing, "AA".into())
                .unwrap_err()
                .kind(),
            ErrorKind::Locked
        );
    }
}

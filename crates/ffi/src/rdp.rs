//! The vault as an RDP session sees it: the connection's settings and
//! credential, pinned certificates, and saving what the user typed.

use std::sync::{Arc, Weak};

use halo_core_model::{
    AudioMode, ColorDepth, CredRef, Credential, CredentialSecret, EffectiveSettings, PinnedCert,
    Protocol, Resolution, Tree,
};
use halo_proto_rdp::rdpfile::RemoteAppFile;
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, Creds, HaloCore};
use crate::session::{env_error, is_password, openable, own_credential, save_typed};

fn rdp_credential(c: &Credential) -> Option<hs::RdpCredential> {
    match &c.secret {
        CredentialSecret::Password { password } => Some(hs::RdpCredential::new(
            &c.username,
            c.domain.as_deref().unwrap_or_default(),
            Zeroizing::new(password.expose().to_owned()),
        )),
        CredentialSecret::SshKey { .. } | CredentialSecret::ApiToken { .. } => None,
    }
}

/// Resolves one RDP connection, at the iPhone resolution when `phone`.
/// Runs under the core lock.
pub(crate) fn resolve_rdp(
    tree: &Tree,
    credentials: &Creds<'_>,
    host: Uuid,
    endpoint: Uuid,
    phone: bool,
) -> Result<hs::RdpTarget, HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let EffectiveSettings::Rdp(r) = &eff.settings else {
        return Err(HaloError::invalid(
            "This isn't a Remote Desktop connection.",
        ));
    };
    let credential = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id).and_then(rdp_credential),
        _ => None,
    }
    .or_else(|| credentials.overlay(host).as_ref().and_then(rdp_credential));
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    let resolution = if phone {
        r.phone_resolution.value.or(r.resolution.value)
    } else {
        r.resolution.value
    };
    let (fixed_size, follow_window) = match resolution {
        Resolution::FitWindow => (None, true),
        Resolution::MatchDisplay => (None, false),
        Resolution::Fixed { width, height } => (Some((width, height)), false),
    };
    Ok(hs::RdpTarget {
        host: address,
        port: eff.port.value,
        nla: r.nla.value,
        credential,
        save: SaveOffer {
            can_save: true,
            replaces: is_password(own),
        },
        color_depth: match r.color_depth.value {
            ColorDepth::Bpp16 => 16,
            ColorDepth::Bpp24 => 24,
            ColorDepth::Bpp32 => 32,
        },
        fixed_size,
        follow_window,
        audio: match r.audio.value {
            AudioMode::Local => hs::Audio::Local,
            AudioMode::Remote => hs::Audio::Remote,
            AudioMode::Off => hs::Audio::Off,
        },
        clipboard: r.clipboard.value,
        keyboard_layout: r.keyboard_layout.value.clone(),
        remote_app: None,
    })
}

/// `DOMAIN\user`, as one user name the vault keeps and the driver splits.
fn vault_username(c: &hs::RdpCredential) -> String {
    match &c.domain {
        Some(d) if !d.is_empty() => format!("{d}\\{}", c.username),
        _ => c.username.clone(),
    }
}

/// The certificate pinned for `host:port`, if any (pins are scoped to the protocol).
pub(crate) fn find_pin(
    core: &HaloCore,
    host: &str,
    port: u16,
    protocol: Protocol,
) -> Result<Option<hs::PinnedCertInfo>, HaloError> {
    core.with_repo(|repo, now| {
        repo.find_pinned_cert(host, port, protocol, now)
            .map_err(HaloError::from_repo)
    })
    .map(|pin| {
        pin.map(|p| hs::PinnedCertInfo {
            sha256: p.sha256,
            not_after_ms: p.not_after_ms,
        })
    })
}

/// Pins `cert` for `host:port`, replacing any pin.
pub(crate) fn store_pin(
    core: &HaloCore,
    protocol: Protocol,
    host: &str,
    port: u16,
    cert: &hs::CertInfo,
) -> Result<(), HaloError> {
    let (sha256, subject, not_after_ms) =
        (cert.sha256.clone(), cert.subject.clone(), cert.not_after_ms);
    core.with_repo(|repo, now| {
        let pin = PinnedCert::new(host, port, protocol, sha256, subject, not_after_ms, now);
        repo.pin_cert(pin, now)
            .map(|_| ())
            .map_err(HaloError::from_repo)
    })
}

/// A RemoteApp opened from an RD Web `.rdp` file: the file says where and
/// what, the user signs in each time (nothing is saved), and certificates are
/// pinned in the vault like any RDP server's.
pub(crate) struct RemoteAppEnv {
    pub(crate) core: Weak<HaloCore>,
    pub(crate) target: hs::RdpTarget,
}

impl RemoteAppEnv {
    /// The session target for `file`, honoring clipboard redirection.
    pub(crate) fn target(file: &RemoteAppFile, keyboard_layout: String) -> hs::RdpTarget {
        hs::RdpTarget {
            host: file.host.clone(),
            port: file.port,
            nla: true,
            credential: None,
            save: SaveOffer {
                can_save: false,
                replaces: false,
            },
            color_depth: 32,
            fixed_size: None,
            follow_window: false,
            audio: hs::Audio::Local,
            clipboard: file.clipboard,
            keyboard_layout,
            remote_app: Some(hs::RemoteAppTarget {
                program: file.program.clone(),
                arguments: file.arguments.clone(),
                load_balance_info: file.load_balance_info.clone(),
            }),
        }
    }

    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

impl hs::RdpEnvironment for RemoteAppEnv {
    fn resolve(&self) -> Result<hs::RdpTarget, EnvError> {
        Ok(self.target.clone())
    }

    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
        find_pin(&*self.core()?, host, port, Protocol::Rdp).map_err(env_error)
    }

    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
        store_pin(&*self.core()?, Protocol::Rdp, host, port, cert).map_err(env_error)
    }

    fn save_typed(&self, _typed: &hs::RdpCredential) -> Result<(), EnvError> {
        Ok(())
    }
}

pub(crate) struct RdpEnv {
    pub(crate) core: Weak<HaloCore>,
    pub(crate) host: Uuid,
    pub(crate) endpoint: Uuid,
    /// Connect at the iPhone resolution.
    pub(crate) phone: bool,
}

impl RdpEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

impl hs::RdpEnvironment for RdpEnv {
    fn resolve(&self) -> Result<hs::RdpTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_rdp(tree, creds, self.host, self.endpoint, self.phone))
            .map_err(env_error)
    }

    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
        find_pin(&*self.core()?, host, port, Protocol::Rdp).map_err(env_error)
    }

    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
        store_pin(&*self.core()?, Protocol::Rdp, host, port, cert).map_err(env_error)
    }

    fn save_typed(&self, typed: &hs::RdpCredential) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = Typed::Password {
            username: vault_username(typed),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_connects_at_its_own_resolution() {
        use halo_core_model::{
            Endpoint, Inheritable, Node, PhoneResolution, ProtocolSettings, RdpSettings,
        };
        let mut tree = Tree::default();
        let mut node = Node::new_host("pc", None, "a", "127.0.0.1");
        let mut settings = RdpSettings::default();
        settings.display.phone_resolution = Inheritable::Value(PhoneResolution::Fixed {
            width: 1920,
            height: 1080,
        });
        let endpoint = node
            .as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::Rdp(settings)));
        let host = node.id;
        tree.upsert(node);
        let creds = std::collections::BTreeMap::new();

        let t = resolve_rdp(&tree, &Creds::of(&creds), host, endpoint, false).unwrap();
        assert_eq!(
            (t.fixed_size, t.follow_window),
            (None, true),
            "Fit window elsewhere"
        );
        let t = resolve_rdp(&tree, &Creds::of(&creds), host, endpoint, true).unwrap();
        assert_eq!((t.fixed_size, t.follow_window), (Some((1920, 1080)), false));
    }

    #[test]
    fn domains_go_back_into_the_user_name() {
        let pw = || Zeroizing::new(String::new());
        let c = hs::RdpCredential::new("CORP\\alice", "", pw());
        assert_eq!(vault_username(&c), "CORP\\alice");
        let c = hs::RdpCredential::new("alice", "", pw());
        assert_eq!(vault_username(&c), "alice");
    }
}

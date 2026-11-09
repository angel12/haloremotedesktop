use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
use crate::node::{Endpoint, Host};
use crate::protocol::{
    ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, PhoneResolution, PiKvmSettings,
    Protocol, ProtocolSettings, ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Scaling,
    ScreenSharingSettings, SshSettings, VncQuality, VncSettings,
};
use crate::tree::{Tree, TreeError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveConnection {
    pub host_id: Uuid,
    pub endpoint_id: Uuid,
    pub protocol: Protocol,
    pub address: Resolved<String>,
    pub port: Resolved<u16>,
    /// Never `CredRef::Inherit`.
    pub credential: Resolved<CredRef>,
    pub settings: EffectiveSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveSettings {
    Rdp(EffectiveRdp),
    Ssh(EffectiveSsh),
    Vnc(EffectiveVnc),
    ScreenSharing(EffectiveScreenSharing),
    Proxmox(EffectiveProxmox),
    PiKvm(EffectivePiKvm),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRdp {
    pub resolution: Resolved<Resolution>,
    pub scaling: Resolved<Scaling>,
    pub dpi_scale: Resolved<DpiScale>,
    pub phone_resolution: Resolved<PhoneResolution>,
    pub color_depth: Resolved<ColorDepth>,
    pub nla: Resolved<bool>,
    pub audio: Resolved<AudioMode>,
    pub clipboard: Resolved<bool>,
    pub keyboard_layout: Resolved<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSsh {
    pub term_type: Resolved<String>,
    pub font_family: Resolved<String>,
    pub font_size: Resolved<u16>,
    pub theme: Resolved<String>,
    pub keepalive_secs: Resolved<u32>,
    pub initial_command: Resolved<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveVnc {
    pub quality: Resolved<VncQuality>,
    pub view_only: Resolved<bool>,
    pub clipboard: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
    pub resize_to_window: Resolved<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveProxmox {
    /// The endpoint's own; never inherited.
    pub guest: Option<ProxmoxGuest>,
    pub console: EffectiveVnc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePiKvm {
    pub view_only: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveScreenSharing {
    pub auth_mode: Resolved<ArdAuthMode>,
    pub quality: Resolved<VncQuality>,
    pub clipboard: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
    pub resize_to_window: Resolved<bool>,
}

/// First layer with a `Value` wins; otherwise the built-in default.
fn first_set<'a, T: Clone + 'a>(
    layers: impl IntoIterator<Item = (Origin, &'a Inheritable<T>)>,
    builtin: T,
) -> Resolved<T> {
    for (origin, v) in layers {
        if let Inheritable::Value(v) = v {
            return Resolved {
                value: v.clone(),
                origin,
            };
        }
    }
    Resolved {
        value: builtin,
        origin: Origin::BuiltIn,
    }
}

impl Tree {
    /// Effective configuration for one endpoint of a host.
    pub fn resolve(
        &self,
        host_id: Uuid,
        endpoint_id: Uuid,
    ) -> Result<EffectiveConnection, TreeError> {
        let node = self.get(host_id).ok_or(TreeError::NotFound(host_id))?;
        let host = node.as_host().ok_or(TreeError::NotAHost(host_id))?;
        let ep = host
            .endpoints
            .get(&endpoint_id)
            .ok_or(TreeError::EndpointNotFound(endpoint_id))?;
        let protocol = ep.protocol();

        let folders = self.folder_chain(node.parent_id);

        let address = match &ep.address_override {
            Some(a) => Resolved {
                value: a.clone(),
                origin: Origin::Own,
            },
            None => Resolved {
                value: host.address.clone(),
                origin: Origin::Host,
            },
        };
        let port = self.resolve_port_under(node.parent_id, &ep.port, protocol);
        let credential = resolve_credential(ep, host, &folders, protocol);
        let settings = self.resolve_settings_under(node.parent_id, &ep.settings);

        Ok(EffectiveConnection {
            host_id,
            endpoint_id,
            protocol,
            address,
            port,
            credential,
            settings,
        })
    }
}

/// First layer that isn't `Inherit` wins; otherwise `Prompt` (built in).
fn first_credential(layers: impl IntoIterator<Item = (Origin, CredRef)>) -> Resolved<CredRef> {
    layers
        .into_iter()
        .find(|(_, c)| *c != CredRef::Inherit)
        .map_or(
            Resolved {
                value: CredRef::Prompt,
                origin: Origin::BuiltIn,
            },
            |(origin, value)| Resolved { value, origin },
        )
}

/// Each folder's credential for `protocol`, then its generic one, nearest folder first.
fn protocol_layers<'a>(
    folders: &'a [(Origin, &'a Defaults)],
    protocol: Protocol,
) -> impl Iterator<Item = (Origin, CredRef)> + 'a {
    folders
        .iter()
        .flat_map(move |(o, d)| [(*o, d.credential_for(protocol)), (*o, d.credential)])
}

fn resolve_credential(
    ep: &Endpoint,
    host: &Host,
    folders: &[(Origin, &Defaults)],
    protocol: Protocol,
) -> Resolved<CredRef> {
    first_credential(
        [
            (Origin::Own, ep.credential),
            (Origin::Host, host.credential),
        ]
        .into_iter()
        .chain(protocol_layers(folders, protocol)),
    )
}

fn resolve_rdp(own: &RdpSettings, folders: &[(Origin, &Defaults)]) -> EffectiveRdp {
    let layers: Vec<(Origin, &RdpSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.rdp.settings)))
        .collect();
    EffectiveRdp {
        resolution: first_set(
            layers.iter().map(|(o, s)| (*o, &s.display.resolution)),
            Resolution::FitWindow,
        ),
        scaling: first_set(
            layers.iter().map(|(o, s)| (*o, &s.display.scaling)),
            Scaling::SmartSizing,
        ),
        dpi_scale: first_set(
            layers.iter().map(|(o, s)| (*o, &s.display.dpi_scale)),
            DpiScale::Auto,
        ),
        phone_resolution: first_set(
            layers
                .iter()
                .map(|(o, s)| (*o, &s.display.phone_resolution)),
            PhoneResolution::SameAsResolution,
        ),
        color_depth: first_set(
            layers.iter().map(|(o, s)| (*o, &s.color_depth)),
            ColorDepth::Bpp32,
        ),
        nla: first_set(layers.iter().map(|(o, s)| (*o, &s.nla)), true),
        audio: first_set(layers.iter().map(|(o, s)| (*o, &s.audio)), AudioMode::Local),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        keyboard_layout: first_set(
            layers.iter().map(|(o, s)| (*o, &s.keyboard_layout)),
            "auto".to_string(),
        ),
    }
}

fn resolve_ssh(own: &SshSettings, folders: &[(Origin, &Defaults)]) -> EffectiveSsh {
    let layers: Vec<(Origin, &SshSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.ssh.settings)))
        .collect();
    EffectiveSsh {
        term_type: first_set(
            layers.iter().map(|(o, s)| (*o, &s.term_type)),
            "xterm-256color".to_string(),
        ),
        font_family: first_set(
            layers.iter().map(|(o, s)| (*o, &s.font_family)),
            "SF Mono".to_string(),
        ),
        font_size: first_set(layers.iter().map(|(o, s)| (*o, &s.font_size)), 13),
        theme: first_set(
            layers.iter().map(|(o, s)| (*o, &s.theme)),
            "dark".to_string(),
        ),
        keepalive_secs: first_set(layers.iter().map(|(o, s)| (*o, &s.keepalive_secs)), 30),
        initial_command: first_set(
            layers.iter().map(|(o, s)| (*o, &s.initial_command)),
            String::new(),
        ),
    }
}

fn resolve_vnc(own: &VncSettings, folders: &[(Origin, &Defaults)]) -> EffectiveVnc {
    resolve_vnc_layers(own, folders.iter().map(|(o, d)| (*o, &d.vnc.settings)))
}

fn resolve_proxmox(own: &ProxmoxSettings, folders: &[(Origin, &Defaults)]) -> EffectiveProxmox {
    EffectiveProxmox {
        guest: own.guest.clone(),
        console: resolve_vnc_layers(
            &own.console,
            folders.iter().map(|(o, d)| (*o, &d.proxmox.settings)),
        ),
    }
}

fn resolve_pikvm(own: &PiKvmSettings, folders: &[(Origin, &Defaults)]) -> EffectivePiKvm {
    let layers: Vec<(Origin, &PiKvmSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.pikvm.settings)))
        .collect();
    EffectivePiKvm {
        view_only: first_set(layers.iter().map(|(o, s)| (*o, &s.view_only)), false),
        scaling: first_set(
            layers.iter().map(|(o, s)| (*o, &s.scaling)),
            Scaling::SmartSizing,
        ),
    }
}

fn resolve_vnc_layers<'a>(
    own: &'a VncSettings,
    folders: impl Iterator<Item = (Origin, &'a VncSettings)>,
) -> EffectiveVnc {
    let layers: Vec<(Origin, &VncSettings)> =
        std::iter::once((Origin::Own, own)).chain(folders).collect();
    EffectiveVnc {
        quality: first_set(
            layers.iter().map(|(o, s)| (*o, &s.quality)),
            VncQuality::High,
        ),
        view_only: first_set(layers.iter().map(|(o, s)| (*o, &s.view_only)), false),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        scaling: first_set(
            layers.iter().map(|(o, s)| (*o, &s.scaling)),
            Scaling::SmartSizing,
        ),
        resize_to_window: first_set(layers.iter().map(|(o, s)| (*o, &s.resize_to_window)), true),
    }
}

fn resolve_screen_sharing(
    own: &ScreenSharingSettings,
    folders: &[(Origin, &Defaults)],
) -> EffectiveScreenSharing {
    let layers: Vec<(Origin, &ScreenSharingSettings)> = std::iter::once((Origin::Own, own))
        .chain(
            folders
                .iter()
                .map(|(o, d)| (*o, &d.screen_sharing.settings)),
        )
        .collect();
    EffectiveScreenSharing {
        auth_mode: first_set(
            layers.iter().map(|(o, s)| (*o, &s.auth_mode)),
            ArdAuthMode::ArdUser,
        ),
        quality: first_set(
            layers.iter().map(|(o, s)| (*o, &s.quality)),
            VncQuality::High,
        ),
        clipboard: first_set(layers.iter().map(|(o, s)| (*o, &s.clipboard)), true),
        scaling: first_set(
            layers.iter().map(|(o, s)| (*o, &s.scaling)),
            Scaling::SmartSizing,
        ),
        resize_to_window: first_set(layers.iter().map(|(o, s)| (*o, &s.resize_to_window)), true),
    }
}

impl Tree {
    /// Folder defaults that apply under `start`: `start` itself (if a folder),
    /// then its ancestor folders, nearest first.
    pub fn folder_chain(&self, start: Option<Uuid>) -> Vec<(Origin, &Defaults)> {
        let Some(start) = start else {
            return Vec::new();
        };
        let Some(node) = self.get(start) else {
            return Vec::new();
        };
        std::iter::once(node)
            .chain(self.ancestors(start))
            .filter_map(|n| n.as_folder().map(|f| (Origin::Folder(n.id), &f.defaults)))
            .collect()
    }

    /// Resolves `settings` as if they belonged to an endpoint directly under `parent`.
    /// For a folder's own defaults, pass the folder's parent: its values report `Own`.
    pub fn resolve_settings_under(
        &self,
        parent: Option<Uuid>,
        settings: &ProtocolSettings,
    ) -> EffectiveSettings {
        let folders = self.folder_chain(parent);
        match settings {
            ProtocolSettings::Rdp(s) => EffectiveSettings::Rdp(resolve_rdp(s, &folders)),
            ProtocolSettings::Ssh(s) => EffectiveSettings::Ssh(resolve_ssh(s, &folders)),
            ProtocolSettings::Vnc(s) => EffectiveSettings::Vnc(resolve_vnc(s, &folders)),
            ProtocolSettings::ScreenSharing(s) => {
                EffectiveSettings::ScreenSharing(resolve_screen_sharing(s, &folders))
            }
            ProtocolSettings::Proxmox(s) => {
                EffectiveSettings::Proxmox(resolve_proxmox(s, &folders))
            }
            ProtocolSettings::PiKvm(s) => EffectiveSettings::PiKvm(resolve_pikvm(s, &folders)),
        }
    }

    pub fn resolve_port_under(
        &self,
        parent: Option<Uuid>,
        own: &Inheritable<u16>,
        protocol: Protocol,
    ) -> Resolved<u16> {
        let folders = self.folder_chain(parent);
        first_set(
            std::iter::once((Origin::Own, own))
                .chain(folders.iter().map(|(o, d)| (*o, d.port_for(protocol)))),
            protocol.default_port(),
        )
    }

    /// The credential an endpoint with these own `layers` (nearest first, e.g.
    /// endpoint then host) would resolve to if it sat directly under `parent`.
    pub fn resolve_credential_under(
        &self,
        parent: Option<Uuid>,
        layers: &[(Origin, CredRef)],
        protocol: Protocol,
    ) -> Resolved<CredRef> {
        let folders = self.folder_chain(parent);
        first_credential(
            layers
                .iter()
                .copied()
                .chain(protocol_layers(&folders, protocol)),
        )
    }

    /// A folder's or host's own credential, inherited through folders' generic credentials.
    pub fn resolve_generic_credential_under(
        &self,
        parent: Option<Uuid>,
        own: CredRef,
    ) -> Resolved<CredRef> {
        first_credential(
            std::iter::once((Origin::Own, own)).chain(
                self.folder_chain(parent)
                    .into_iter()
                    .map(|(o, d)| (o, d.credential)),
            ),
        )
    }

    /// Folder `folder`'s credential for `protocol`, as an endpoint directly
    /// inside it would see it: the folder's own protocol credential (`Own`),
    /// then its own generic credential (`Folder(folder)`), then each ancestor
    /// folder's protocol and generic credential, nearest first.
    pub fn resolve_protocol_credential_under(
        &self,
        folder: Uuid,
        protocol: Protocol,
    ) -> Resolved<CredRef> {
        let own = self
            .get(folder)
            .and_then(|n| n.as_folder())
            .map_or(CredRef::Inherit, |f| f.defaults.credential_for(protocol));
        // The chain starts with the folder itself; its protocol credential was
        // checked as `own` above, so only its generic credential can match there.
        let folders = self.folder_chain(Some(folder));
        first_credential(
            std::iter::once((Origin::Own, own)).chain(protocol_layers(&folders, protocol)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{Endpoint, Node};
    use crate::protocol::{ProtocolSettings, Resolution};

    #[test]
    fn resolve_under_folder_uses_folder_then_ancestors() {
        let mut fx = fixture();
        fx.tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .ssh
            .port = Inheritable::Value(2222);
        let own = Inheritable::Inherit;
        assert_eq!(
            fx.tree
                .resolve_port_under(Some(fx.linux), &own, Protocol::Ssh),
            Resolved {
                value: 2222,
                origin: Origin::Folder(fx.prod)
            }
        );
        assert_eq!(
            fx.tree.resolve_port_under(None, &own, Protocol::Ssh),
            Resolved {
                value: 22,
                origin: Origin::BuiltIn
            }
        );
        let settings = ProtocolSettings::new_default(Protocol::Rdp);
        let EffectiveSettings::Rdp(rdp) = fx.tree.resolve_settings_under(Some(fx.linux), &settings)
        else {
            panic!("not rdp")
        };
        assert_eq!(rdp.resolution.origin, Origin::BuiltIn);
    }

    #[test]
    fn credential_chains_under_folder() {
        let fx = fixture();
        assert_eq!(
            fx.tree
                .resolve_generic_credential_under(Some(fx.linux), CredRef::Inherit),
            Resolved {
                value: CredRef::Saved(fx.root_key),
                origin: Origin::Folder(fx.linux)
            }
        );
        assert_eq!(
            fx.tree
                .resolve_generic_credential_under(None, CredRef::Inherit),
            Resolved {
                value: CredRef::Prompt,
                origin: Origin::BuiltIn
            }
        );
    }

    #[test]
    fn folder_protocol_credential_starts_at_the_folder() {
        let mut fx = fixture();
        // Linux: generic root-key, SSH inherits -> the folder's own generic.
        assert_eq!(
            fx.tree
                .resolve_protocol_credential_under(fx.linux, Protocol::Ssh),
            Resolved {
                value: CredRef::Saved(fx.root_key),
                origin: Origin::Folder(fx.linux)
            }
        );
        // Matches what an endpoint under Linux resolves to.
        assert_eq!(
            fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap().credential,
            fx.tree
                .resolve_protocol_credential_under(fx.linux, Protocol::Ssh)
        );
        // An ancestor's protocol credential beats its own generic one.
        let rdp_admin = Uuid::new_v4();
        let prod = fx.tree.get_mut(fx.prod).unwrap().as_folder_mut().unwrap();
        prod.defaults.rdp.credential = CredRef::Saved(rdp_admin);
        fx.tree
            .get_mut(fx.linux)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .credential = CredRef::Inherit;
        assert_eq!(
            fx.tree
                .resolve_protocol_credential_under(fx.linux, Protocol::Rdp),
            Resolved {
                value: CredRef::Saved(rdp_admin),
                origin: Origin::Folder(fx.prod)
            }
        );
        assert_eq!(
            fx.tree
                .resolve_protocol_credential_under(fx.linux, Protocol::Ssh),
            Resolved {
                value: CredRef::Saved(fx.domain_admin),
                origin: Origin::Folder(fx.prod)
            }
        );
        // The folder's own protocol credential wins and reports `Own`.
        let id = Uuid::new_v4();
        fx.tree
            .get_mut(fx.linux)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .ssh
            .credential = CredRef::Saved(id);
        assert_eq!(
            fx.tree
                .resolve_protocol_credential_under(fx.linux, Protocol::Ssh),
            Resolved {
                value: CredRef::Saved(id),
                origin: Origin::Own
            }
        );
        // Not a folder: nothing applies.
        assert_eq!(
            fx.tree
                .resolve_protocol_credential_under(Uuid::new_v4(), Protocol::Ssh),
            Resolved {
                value: CredRef::Prompt,
                origin: Origin::BuiltIn
            }
        );
    }

    struct Fx {
        tree: Tree,
        prod: Uuid,
        linux: Uuid,
        db01: Uuid,
        db01_ssh: Uuid,
        db01_vnc: Uuid,
        web02: Uuid,
        web02_rdp: Uuid,
        domain_admin: Uuid,
        root_key: Uuid,
        vnc_pw: Uuid,
        web_local: Uuid,
    }

    /// Prod (domain-admin) / Linux (root-key) / db01 {SSH inherit, VNC vnc-pw}
    /// Prod / web02 (host: web-local) {RDP inherit}
    fn fixture() -> Fx {
        let (domain_admin, root_key, vnc_pw, web_local) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );

        let mut prod = Node::new_folder("Prod", None, "V");
        prod.as_folder_mut().unwrap().defaults.credential = CredRef::Saved(domain_admin);
        let mut linux = Node::new_folder("Linux", Some(prod.id), "V");
        linux.as_folder_mut().unwrap().defaults.credential = CredRef::Saved(root_key);

        let mut db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let h = db01.as_host_mut().unwrap();
        let db01_ssh = h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let mut vnc = Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc));
        vnc.credential = CredRef::Saved(vnc_pw);
        let db01_vnc = h.add_endpoint(vnc);

        let mut web02 = Node::new_host("web02", Some(prod.id), "k", "10.99.1.12");
        let h = web02.as_host_mut().unwrap();
        h.credential = CredRef::Saved(web_local);
        let web02_rdp = h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));

        let fx_ids = (prod.id, linux.id, db01.id, web02.id);
        let mut tree = Tree::new();
        tree.upsert(prod);
        tree.upsert(linux);
        tree.upsert(db01);
        tree.upsert(web02);
        Fx {
            tree,
            prod: fx_ids.0,
            linux: fx_ids.1,
            db01: fx_ids.2,
            db01_ssh,
            db01_vnc,
            web02: fx_ids.3,
            web02_rdp,
            domain_admin,
            root_key,
            vnc_pw,
            web_local,
        }
    }

    fn rdp(e: &EffectiveConnection) -> &EffectiveRdp {
        let EffectiveSettings::Rdp(r) = &e.settings else {
            panic!("not rdp")
        };
        r
    }

    #[test]
    fn credential_inherits_from_nearest_folder() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Saved(fx.root_key),
                origin: Origin::Folder(fx.linux)
            }
        );
    }

    #[test]
    fn endpoint_credential_overrides_everything() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Saved(fx.vnc_pw),
                origin: Origin::Own
            }
        );
    }

    #[test]
    fn host_credential_overrides_folders() {
        let fx = fixture();
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Saved(fx.web_local),
                origin: Origin::Host
            }
        );
    }

    #[test]
    fn per_protocol_folder_credential_beats_generic() {
        let mut fx = fixture();
        let rdp_admin = Uuid::new_v4();
        fx.tree
            .get_mut(fx.web02)
            .unwrap()
            .as_host_mut()
            .unwrap()
            .credential = CredRef::Inherit;
        fx.tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .rdp
            .credential = CredRef::Saved(rdp_admin);
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Saved(rdp_admin),
                origin: Origin::Folder(fx.prod)
            }
        );
    }

    #[test]
    fn generic_folder_credential_applies_without_protocol_credential() {
        let mut fx = fixture();
        fx.tree
            .get_mut(fx.web02)
            .unwrap()
            .as_host_mut()
            .unwrap()
            .credential = CredRef::Inherit;
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Saved(fx.domain_admin),
                origin: Origin::Folder(fx.prod)
            }
        );
    }

    #[test]
    fn prompt_on_endpoint_stops_the_walk() {
        let mut fx = fixture();
        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints.get_mut(&fx.db01_ssh).unwrap().credential = CredRef::Prompt;
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Prompt,
                origin: Origin::Own
            }
        );
    }

    #[test]
    fn falls_back_to_prompt_when_nothing_is_set() {
        let mut tree = Tree::new();
        let mut host = Node::new_host("lone", None, "V", "10.9.9.9");
        let ep = host
            .as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        let id = host.id;
        tree.upsert(host);
        let e = tree.resolve(id, ep).unwrap();
        assert_eq!(
            e.credential,
            Resolved {
                value: CredRef::Prompt,
                origin: Origin::BuiltIn
            }
        );
        assert_eq!(
            e.port,
            Resolved {
                value: 22,
                origin: Origin::BuiltIn
            }
        );
    }

    #[test]
    fn settings_inherit_from_folder_with_origin() {
        let mut fx = fixture();
        fx.tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .rdp
            .settings
            .display
            .resolution = Inheritable::Value(Resolution::Fixed {
            width: 1920,
            height: 1080,
        });
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            rdp(&e).resolution,
            Resolved {
                value: Resolution::Fixed {
                    width: 1920,
                    height: 1080
                },
                origin: Origin::Folder(fx.prod)
            }
        );
        assert_eq!(
            rdp(&e).scaling,
            Resolved {
                value: Scaling::SmartSizing,
                origin: Origin::BuiltIn
            }
        );
    }

    #[test]
    fn endpoint_setting_overrides_folder() {
        let mut fx = fixture();
        fx.tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .rdp
            .settings
            .display
            .resolution = Inheritable::Value(Resolution::Fixed {
            width: 1920,
            height: 1080,
        });
        let host = fx.tree.get_mut(fx.web02).unwrap().as_host_mut().unwrap();
        let ProtocolSettings::Rdp(s) = &mut host.endpoints.get_mut(&fx.web02_rdp).unwrap().settings
        else {
            panic!("not rdp")
        };
        s.display.resolution = Inheritable::Value(Resolution::FitWindow);
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            rdp(&e).resolution,
            Resolved {
                value: Resolution::FitWindow,
                origin: Origin::Own
            }
        );
    }

    #[test]
    fn port_resolution() {
        let mut fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.port,
            Resolved {
                value: 22,
                origin: Origin::BuiltIn
            }
        );

        fx.tree
            .get_mut(fx.linux)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .ssh
            .port = Inheritable::Value(2222);
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.port,
            Resolved {
                value: 2222,
                origin: Origin::Folder(fx.linux)
            }
        );

        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints.get_mut(&fx.db01_ssh).unwrap().port = Inheritable::Value(2200);
        let e = fx.tree.resolve(fx.db01, fx.db01_ssh).unwrap();
        assert_eq!(
            e.port,
            Resolved {
                value: 2200,
                origin: Origin::Own
            }
        );
    }

    #[test]
    fn phone_resolution_defaults_to_same_and_inherits() {
        let mut fx = fixture();
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            rdp(&e).phone_resolution,
            Resolved {
                value: PhoneResolution::SameAsResolution,
                origin: Origin::BuiltIn
            }
        );
        fx.tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults
            .rdp
            .settings
            .display
            .phone_resolution = Inheritable::Value(PhoneResolution::Fixed {
            width: 1920,
            height: 1080,
        });
        let e = fx.tree.resolve(fx.web02, fx.web02_rdp).unwrap();
        assert_eq!(
            rdp(&e).phone_resolution,
            Resolved {
                value: PhoneResolution::Fixed {
                    width: 1920,
                    height: 1080
                },
                origin: Origin::Folder(fx.prod)
            }
        );
    }

    #[test]
    fn resize_to_window_defaults_on_and_inherits() {
        let mut fx = fixture();
        let vnc = |fx: &Fx| match fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap().settings {
            EffectiveSettings::Vnc(v) => v.resize_to_window,
            _ => panic!("not vnc"),
        };
        assert_eq!(
            vnc(&fx),
            Resolved {
                value: true,
                origin: Origin::BuiltIn
            }
        );
        let linux = fx.tree.get_mut(fx.linux).unwrap().as_folder_mut().unwrap();
        linux.defaults.vnc.settings.resize_to_window = Inheritable::Value(false);
        assert_eq!(
            vnc(&fx),
            Resolved {
                value: false,
                origin: Origin::Folder(fx.linux)
            }
        );
    }

    #[test]
    fn address_resolution() {
        let mut fx = fixture();
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(
            e.address,
            Resolved {
                value: "10.99.4.21".to_string(),
                origin: Origin::Host
            }
        );

        let host = fx.tree.get_mut(fx.db01).unwrap().as_host_mut().unwrap();
        host.endpoints
            .get_mut(&fx.db01_vnc)
            .unwrap()
            .address_override = Some("10.99.9.21".into());
        let e = fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap();
        assert_eq!(
            e.address,
            Resolved {
                value: "10.99.9.21".to_string(),
                origin: Origin::Own
            }
        );
    }

    #[test]
    fn resolve_errors() {
        let fx = fixture();
        let missing = Uuid::new_v4();
        assert_eq!(
            fx.tree.resolve(missing, fx.db01_ssh).unwrap_err(),
            TreeError::NotFound(missing)
        );
        assert_eq!(
            fx.tree.resolve(fx.prod, fx.db01_ssh).unwrap_err(),
            TreeError::NotAHost(fx.prod)
        );
        assert_eq!(
            fx.tree.resolve(fx.db01, missing).unwrap_err(),
            TreeError::EndpointNotFound(missing)
        );
    }

    #[test]
    fn pikvm_inherits_view_only_scaling_credential_and_port() {
        let mut fx = fixture();
        let token = Uuid::new_v4();
        let d = &mut fx
            .tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults;
        d.pikvm.credential = CredRef::Saved(token);
        d.pikvm.port = Inheritable::Value(8443);
        d.pikvm.settings.view_only = Inheritable::Value(true);
        d.pikvm.settings.scaling = Inheritable::Value(Scaling::ActualSize);
        // VNC defaults on the same folder must not leak into PiKVM.
        d.vnc.settings.view_only = Inheritable::Value(false);

        let mut host = Node::new_host("kvm", Some(fx.prod), "k", "10.0.0.6");
        let ep =
            host.as_host_mut()
                .unwrap()
                .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                    Protocol::PiKvm,
                )));
        let host_id = host.id;
        fx.tree.upsert(host);

        let e = fx.tree.resolve(host_id, ep).unwrap();
        assert_eq!(e.protocol, Protocol::PiKvm);
        assert_eq!(e.port.value, 8443);
        assert_eq!(e.credential.value, CredRef::Saved(token));
        let EffectiveSettings::PiKvm(p) = e.settings else {
            panic!("not pikvm")
        };
        assert!(p.view_only.value);
        assert_eq!(p.view_only.origin, Origin::Folder(fx.prod));
        assert_eq!(p.scaling.value, Scaling::ActualSize);

        // The endpoint's own value beats the folder's.
        let host = fx.tree.get_mut(host_id).unwrap().as_host_mut().unwrap();
        let ProtocolSettings::PiKvm(s) = &mut host.endpoints.get_mut(&ep).unwrap().settings else {
            panic!("not pikvm")
        };
        s.view_only = Inheritable::Value(false);
        let e = fx.tree.resolve(host_id, ep).unwrap();
        let EffectiveSettings::PiKvm(p) = e.settings else {
            panic!("not pikvm")
        };
        assert!(!p.view_only.value);
        assert_eq!(p.view_only.origin, Origin::Own);
    }

    #[test]
    fn pikvm_falls_back_to_the_built_in_defaults() {
        let mut fx = fixture();
        let mut host = Node::new_host("kvm", Some(fx.prod), "k", "10.0.0.6");
        let ep =
            host.as_host_mut()
                .unwrap()
                .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                    Protocol::PiKvm,
                )));
        let host_id = host.id;
        fx.tree.upsert(host);
        let e = fx.tree.resolve(host_id, ep).unwrap();
        assert_eq!(e.port.value, 443);
        let EffectiveSettings::PiKvm(p) = e.settings else {
            panic!("not pikvm")
        };
        assert!(!p.view_only.value);
        assert_eq!(p.scaling.value, Scaling::SmartSizing);
    }

    #[test]
    fn proxmox_inherits_console_settings_credential_and_port_but_not_the_guest() {
        use crate::protocol::{GuestKind, ProxmoxGuest, ProxmoxSettings};
        let mut fx = fixture();
        let token = Uuid::new_v4();
        let d = &mut fx
            .tree
            .get_mut(fx.prod)
            .unwrap()
            .as_folder_mut()
            .unwrap()
            .defaults;
        d.proxmox.credential = CredRef::Saved(token);
        d.proxmox.port = Inheritable::Value(8007);
        d.proxmox.settings.view_only = Inheritable::Value(true);
        // VNC defaults on the same folder must not leak into Proxmox.
        d.vnc.settings.quality = Inheritable::Value(VncQuality::Low);

        let guest = ProxmoxGuest {
            node: "pve1".into(),
            vmid: 100,
            kind: GuestKind::Qemu,
            name: None,
        };
        let mut host = Node::new_host("pve", Some(fx.prod), "k", "10.0.0.5");
        let ep =
            host.as_host_mut()
                .unwrap()
                .add_endpoint(Endpoint::new(ProtocolSettings::Proxmox(ProxmoxSettings {
                    guest: Some(guest.clone()),
                    console: Default::default(),
                })));
        let host_id = host.id;
        fx.tree.upsert(host);

        let e = fx.tree.resolve(host_id, ep).unwrap();
        assert_eq!(e.protocol, Protocol::Proxmox);
        assert_eq!(e.port.value, 8007);
        assert_eq!(e.credential.value, CredRef::Saved(token));
        let EffectiveSettings::Proxmox(p) = e.settings else {
            panic!("not proxmox")
        };
        assert_eq!(p.guest, Some(guest));
        assert!(p.console.view_only.value);
        assert_eq!(p.console.view_only.origin, Origin::Folder(fx.prod));
        assert_eq!(p.console.quality.value, VncQuality::High);
    }
}

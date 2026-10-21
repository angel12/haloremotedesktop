use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
use crate::node::{Endpoint, Host};
use crate::protocol::{
    ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, Protocol, ProtocolSettings,
    RdpSettings, Resolution, Scaling, ScreenSharingSettings, SshSettings, VncQuality, VncSettings,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRdp {
    pub resolution: Resolved<Resolution>,
    pub scaling: Resolved<Scaling>,
    pub dpi_scale: Resolved<DpiScale>,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveScreenSharing {
    pub auth_mode: Resolved<ArdAuthMode>,
    pub quality: Resolved<VncQuality>,
    pub clipboard: Resolved<bool>,
    pub scaling: Resolved<Scaling>,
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

        let folders: Vec<(Origin, &Defaults)> = self
            .ancestors(host_id)
            .into_iter()
            .filter_map(|n| n.as_folder().map(|f| (Origin::Folder(n.id), &f.defaults)))
            .collect();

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
        let port = first_set(
            std::iter::once((Origin::Own, &ep.port))
                .chain(folders.iter().map(|(o, d)| (*o, d.port_for(protocol)))),
            protocol.default_port(),
        );
        let credential = resolve_credential(ep, host, &folders, protocol);
        let settings = match &ep.settings {
            ProtocolSettings::Rdp(s) => EffectiveSettings::Rdp(resolve_rdp(s, &folders)),
            ProtocolSettings::Ssh(s) => EffectiveSettings::Ssh(resolve_ssh(s, &folders)),
            ProtocolSettings::Vnc(s) => EffectiveSettings::Vnc(resolve_vnc(s, &folders)),
            ProtocolSettings::ScreenSharing(s) => {
                EffectiveSettings::ScreenSharing(resolve_screen_sharing(s, &folders))
            }
        };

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

fn resolve_credential(
    ep: &Endpoint,
    host: &Host,
    folders: &[(Origin, &Defaults)],
    protocol: Protocol,
) -> Resolved<CredRef> {
    if ep.credential != CredRef::Inherit {
        return Resolved {
            value: ep.credential,
            origin: Origin::Own,
        };
    }
    if host.credential != CredRef::Inherit {
        return Resolved {
            value: host.credential,
            origin: Origin::Host,
        };
    }
    for (origin, defaults) in folders {
        for c in [defaults.credential_for(protocol), defaults.credential] {
            if c != CredRef::Inherit {
                return Resolved {
                    value: c,
                    origin: *origin,
                };
            }
        }
    }
    Resolved {
        value: CredRef::Prompt,
        origin: Origin::BuiltIn,
    }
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
            "default".to_string(),
        ),
        keepalive_secs: first_set(layers.iter().map(|(o, s)| (*o, &s.keepalive_secs)), 30),
        initial_command: first_set(
            layers.iter().map(|(o, s)| (*o, &s.initial_command)),
            String::new(),
        ),
    }
}

fn resolve_vnc(own: &VncSettings, folders: &[(Origin, &Defaults)]) -> EffectiveVnc {
    let layers: Vec<(Origin, &VncSettings)> = std::iter::once((Origin::Own, own))
        .chain(folders.iter().map(|(o, d)| (*o, &d.vnc.settings)))
        .collect();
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

    /// A folder's or host's own credential, inherited through folders' generic credentials.
    pub fn resolve_generic_credential_under(
        &self,
        parent: Option<Uuid>,
        own: CredRef,
    ) -> Resolved<CredRef> {
        if own != CredRef::Inherit {
            return Resolved {
                value: own,
                origin: Origin::Own,
            };
        }
        for (origin, defaults) in self.folder_chain(parent) {
            if defaults.credential != CredRef::Inherit {
                return Resolved {
                    value: defaults.credential,
                    origin,
                };
            }
        }
        Resolved {
            value: CredRef::Prompt,
            origin: Origin::BuiltIn,
        }
    }

    /// A folder's per-protocol credential: own, then each folder's protocol and generic credential.
    pub fn resolve_protocol_credential_under(
        &self,
        parent: Option<Uuid>,
        own: CredRef,
        protocol: Protocol,
    ) -> Resolved<CredRef> {
        if own != CredRef::Inherit {
            return Resolved {
                value: own,
                origin: Origin::Own,
            };
        }
        for (origin, defaults) in self.folder_chain(parent) {
            for c in [defaults.credential_for(protocol), defaults.credential] {
                if c != CredRef::Inherit {
                    return Resolved { value: c, origin };
                }
            }
        }
        Resolved {
            value: CredRef::Prompt,
            origin: Origin::BuiltIn,
        }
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
        let id = Uuid::new_v4();
        assert_eq!(
            fx.tree.resolve_protocol_credential_under(
                Some(fx.linux),
                CredRef::Saved(id),
                Protocol::Ssh
            ),
            Resolved {
                value: CredRef::Saved(id),
                origin: Origin::Own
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
}

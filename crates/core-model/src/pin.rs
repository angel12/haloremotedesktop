//! Pinning inherited values before a node changes parents.
//!
//! A node that moves to another place in the tree (or another vault) would
//! inherit from different folders. `pin_inherited` writes the values it
//! inherited at the old place into the node itself, so it resolves the same
//! at the new one.

use uuid::Uuid;

use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
use crate::node::{Node, NodeKind};
use crate::protocol::{PiKvmSettings, Protocol, ProtocolSettings, ProxmoxSettings, VncSettings};
use crate::resolve::EffectiveSettings;
use crate::tree::Tree;

/// A field that inherits is pinned when the old place gave it a value from a
/// folder, or the new place would give it a different one.
fn pin<T: Clone + PartialEq>(field: &mut Inheritable<T>, old: &Resolved<T>, new: &Resolved<T>) {
    if matches!(field, Inheritable::Inherit)
        && (matches!(old.origin, Origin::Folder(_)) || old.value != new.value)
    {
        *field = Inheritable::Value(old.value.clone());
    }
}

fn pin_credential(field: &mut CredRef, old: &Resolved<CredRef>, new: &Resolved<CredRef>) {
    if *field == CredRef::Inherit
        && (matches!(old.origin, Origin::Folder(_)) || old.value != new.value)
    {
        *field = old.value;
    }
}

macro_rules! pin_fields {
    ($settings:expr, $old:expr, $new:expr, $($($path:ident).+),+) => {
        $( pin(&mut $settings.$($path).+, &$old.$($path).+, &$new.$($path).+); )+
    };
}

fn pin_vnc(
    s: &mut VncSettings,
    old: &crate::resolve::EffectiveVnc,
    new: &crate::resolve::EffectiveVnc,
) {
    pin_fields!(
        s,
        old,
        new,
        quality,
        view_only,
        clipboard,
        scaling,
        resize_to_window
    );
}

fn pin_pikvm(
    s: &mut PiKvmSettings,
    old: &crate::resolve::EffectivePiKvm,
    new: &crate::resolve::EffectivePiKvm,
) {
    pin_fields!(s, old, new, view_only, scaling);
}

/// Pins `settings` (an endpoint's, or a folder's defaults for one protocol)
/// given what `old_tree` and `new_tree` resolve under each parent.
fn pin_settings(
    settings: &mut ProtocolSettings,
    old_tree: &Tree,
    old_parent: Option<Uuid>,
    new_tree: &Tree,
    new_parent: Option<Uuid>,
) {
    let old = old_tree.resolve_settings_under(old_parent, settings);
    let new = new_tree.resolve_settings_under(new_parent, settings);
    match (settings, old, new) {
        (ProtocolSettings::Rdp(s), EffectiveSettings::Rdp(o), EffectiveSettings::Rdp(n)) => {
            pin(&mut s.display.resolution, &o.resolution, &n.resolution);
            pin(&mut s.display.scaling, &o.scaling, &n.scaling);
            pin(&mut s.display.dpi_scale, &o.dpi_scale, &n.dpi_scale);
            pin(
                &mut s.display.phone_resolution,
                &o.phone_resolution,
                &n.phone_resolution,
            );
            pin_fields!(s, o, n, color_depth, nla, audio, clipboard, keyboard_layout);
        }
        (ProtocolSettings::Ssh(s), EffectiveSettings::Ssh(o), EffectiveSettings::Ssh(n)) => {
            pin_fields!(
                s,
                o,
                n,
                term_type,
                font_family,
                font_size,
                theme,
                keepalive_secs,
                initial_command
            );
        }
        (ProtocolSettings::Vnc(s), EffectiveSettings::Vnc(o), EffectiveSettings::Vnc(n)) => {
            pin_vnc(s, &o, &n);
        }
        (
            ProtocolSettings::ScreenSharing(s),
            EffectiveSettings::ScreenSharing(o),
            EffectiveSettings::ScreenSharing(n),
        ) => {
            pin_fields!(
                s,
                o,
                n,
                auth_mode,
                quality,
                clipboard,
                scaling,
                resize_to_window
            );
        }
        (
            ProtocolSettings::Proxmox(s),
            EffectiveSettings::Proxmox(o),
            EffectiveSettings::Proxmox(n),
        ) => pin_vnc(&mut s.console, &o.console, &n.console),
        (ProtocolSettings::PiKvm(s), EffectiveSettings::PiKvm(o), EffectiveSettings::PiKvm(n)) => {
            pin_pikvm(s, &o, &n);
        }
        // The effective settings always match the settings' own protocol.
        _ => {}
    }
}

const PROTOCOLS: [Protocol; 6] = [
    Protocol::Rdp,
    Protocol::Ssh,
    Protocol::Vnc,
    Protocol::ScreenSharing,
    Protocol::Proxmox,
    Protocol::PiKvm,
];

/// Makes `node`, as a child of `new_parent` in `new_tree`, resolve exactly as it
/// did as a child of `old_parent` in `old_tree`, by writing inherited
/// credentials, ports and protocol settings into it.
///
/// For a computer, each endpoint is pinned. For a folder, its defaults are
/// pinned, so everything below it resolves the same way. Fields the node (or,
/// for a folder, its generic credential) already sets are left alone.
///
/// `old_tree` and `new_tree` may be the same tree. The node itself need not be
/// in either.
pub fn pin_inherited(
    node: &mut Node,
    old_tree: &Tree,
    old_parent: Option<Uuid>,
    new_tree: &Tree,
    new_parent: Option<Uuid>,
) {
    match &mut node.kind {
        NodeKind::Host(host) => {
            let host_credential = host.credential;
            for ep in host.endpoints.values_mut() {
                let protocol = ep.protocol();
                let layers = [
                    (Origin::Own, ep.credential),
                    (Origin::Host, host_credential),
                ];
                let old = old_tree.resolve_credential_under(old_parent, &layers, protocol);
                let new = new_tree.resolve_credential_under(new_parent, &layers, protocol);
                pin_credential(&mut ep.credential, &old, &new);
                let old = old_tree.resolve_port_under(old_parent, &ep.port, protocol);
                let new = new_tree.resolve_port_under(new_parent, &ep.port, protocol);
                pin(&mut ep.port, &old, &new);
                pin_settings(&mut ep.settings, old_tree, old_parent, new_tree, new_parent);
            }
        }
        NodeKind::Folder(folder) => {
            let d = &mut folder.defaults;
            for protocol in PROTOCOLS {
                // A folder's own generic credential beats everything above it.
                if d.credential == CredRef::Inherit {
                    let old = old_tree.resolve_credential_under(old_parent, &[], protocol);
                    let new = new_tree.resolve_credential_under(new_parent, &[], protocol);
                    match protocol {
                        Protocol::Rdp => pin_credential(&mut d.rdp.credential, &old, &new),
                        Protocol::Ssh => pin_credential(&mut d.ssh.credential, &old, &new),
                        Protocol::Vnc => pin_credential(&mut d.vnc.credential, &old, &new),
                        Protocol::ScreenSharing => {
                            pin_credential(&mut d.screen_sharing.credential, &old, &new)
                        }
                        Protocol::Proxmox => pin_credential(&mut d.proxmox.credential, &old, &new),
                        Protocol::PiKvm => pin_credential(&mut d.pikvm.credential, &old, &new),
                    }
                }
                let own = Inheritable::<u16>::Inherit;
                let old = old_tree.resolve_port_under(old_parent, &own, protocol);
                let new = new_tree.resolve_port_under(new_parent, &own, protocol);
                match protocol {
                    Protocol::Rdp => pin(&mut d.rdp.port, &old, &new),
                    Protocol::Ssh => pin(&mut d.ssh.port, &old, &new),
                    Protocol::Vnc => pin(&mut d.vnc.port, &old, &new),
                    Protocol::ScreenSharing => pin(&mut d.screen_sharing.port, &old, &new),
                    Protocol::Proxmox => pin(&mut d.proxmox.port, &old, &new),
                    Protocol::PiKvm => pin(&mut d.pikvm.port, &old, &new),
                }
            }
            let mut rdp = ProtocolSettings::Rdp(d.rdp.settings.clone());
            let mut ssh = ProtocolSettings::Ssh(d.ssh.settings.clone());
            let mut vnc = ProtocolSettings::Vnc(d.vnc.settings.clone());
            let mut ss = ProtocolSettings::ScreenSharing(d.screen_sharing.settings.clone());
            let mut pve = ProtocolSettings::Proxmox(ProxmoxSettings {
                guest: None,
                console: d.proxmox.settings.clone(),
            });
            let mut kvm = ProtocolSettings::PiKvm(d.pikvm.settings.clone());
            for s in [&mut rdp, &mut ssh, &mut vnc, &mut ss, &mut pve, &mut kvm] {
                pin_settings(s, old_tree, old_parent, new_tree, new_parent);
            }
            if let ProtocolSettings::Rdp(s) = rdp {
                d.rdp.settings = s;
            }
            if let ProtocolSettings::Ssh(s) = ssh {
                d.ssh.settings = s;
            }
            if let ProtocolSettings::Vnc(s) = vnc {
                d.vnc.settings = s;
            }
            if let ProtocolSettings::ScreenSharing(s) = ss {
                d.screen_sharing.settings = s;
            }
            if let ProtocolSettings::Proxmox(s) = pve {
                d.proxmox.settings = s.console;
            }
            if let ProtocolSettings::PiKvm(s) = kvm {
                d.pikvm.settings = s;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Endpoint;
    use crate::protocol::{ColorDepth, Resolution};
    use crate::resolve::{EffectiveConnection, EffectiveRdp, EffectiveSsh};

    struct Fx {
        src: Tree,
        prod: Uuid,
        linux: Uuid,
        db01: Uuid,
        key_a: Uuid,
    }

    /// Prod (generic cred A, SSH port 2222, SSH font 15, RDP color 16-bit)
    /// / Linux (empty) / db01 {SSH, RDP}
    fn fixture() -> Fx {
        let key_a = Uuid::new_v4();
        let mut prod = Node::new_folder("Prod", None, "V");
        let d = &mut prod.as_folder_mut().unwrap().defaults;
        d.credential = CredRef::Saved(key_a);
        d.ssh.port = Inheritable::Value(2222);
        d.ssh.settings.font_size = Inheritable::Value(15);
        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp16);
        let linux = Node::new_folder("Linux", Some(prod.id), "V");
        let mut db01 = Node::new_host("db01", Some(linux.id), "V", "10.99.4.21");
        let h = db01.as_host_mut().unwrap();
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
        let (p, l, d) = (prod.id, linux.id, db01.id);
        let mut src = Tree::new();
        src.upsert(prod);
        src.upsert(linux);
        src.upsert(db01);
        Fx {
            src,
            prod: p,
            linux: l,
            db01: d,
            key_a,
        }
    }

    fn endpoints(tree: &Tree, host: Uuid) -> Vec<EffectiveConnection> {
        let ids: Vec<Uuid> = tree
            .get(host)
            .unwrap()
            .as_host()
            .unwrap()
            .endpoints
            .keys()
            .copied()
            .collect();
        ids.into_iter()
            .map(|e| tree.resolve(host, e).unwrap())
            .collect()
    }

    /// Compares resolved values, ignoring where they came from.
    fn same_values(a: &EffectiveConnection, b: &EffectiveConnection) {
        assert_eq!(a.protocol, b.protocol);
        assert_eq!(a.port.value, b.port.value);
        assert_eq!(a.credential.value, b.credential.value);
        match (&a.settings, &b.settings) {
            (EffectiveSettings::Ssh(x), EffectiveSettings::Ssh(y)) => {
                let (x, y): (&EffectiveSsh, &EffectiveSsh) = (x, y);
                assert_eq!(x.font_size.value, y.font_size.value);
                assert_eq!(x.theme.value, y.theme.value);
            }
            (EffectiveSettings::Rdp(x), EffectiveSettings::Rdp(y)) => {
                let (x, y): (&EffectiveRdp, &EffectiveRdp) = (x, y);
                assert_eq!(x.color_depth.value, y.color_depth.value);
                assert_eq!(x.resolution.value, y.resolution.value);
            }
            _ => panic!("protocols differ"),
        }
    }

    #[test]
    fn a_host_resolves_the_same_in_an_empty_tree() {
        let fx = fixture();
        let before = endpoints(&fx.src, fx.db01);
        let mut copy = fx.src.get(fx.db01).unwrap().clone();
        let dst = Tree::new();
        let old_parent = copy.parent_id;
        pin_inherited(&mut copy, &fx.src, old_parent, &dst, None);
        copy.parent_id = None;
        let mut dst = dst;
        let id = copy.id;
        dst.upsert(copy);
        let after = endpoints(&dst, id);
        for (a, b) in before.iter().zip(after.iter()) {
            same_values(a, b);
        }
        let ssh = after.iter().find(|e| e.protocol == Protocol::Ssh).unwrap();
        assert_eq!(ssh.port.value, 2222);
        assert_eq!(ssh.credential.value, CredRef::Saved(fx.key_a));
        // Pinned values belong to the host itself now.
        assert_eq!(ssh.port.origin, Origin::Own);
    }

    #[test]
    fn a_host_resolves_the_same_under_a_folder_with_other_defaults() {
        let fx = fixture();
        let mut dst = Tree::new();
        let mut other = Node::new_folder("Other", None, "V");
        let d = &mut other.as_folder_mut().unwrap().defaults;
        d.credential = CredRef::Saved(Uuid::new_v4());
        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp24);
        d.rdp.settings.display.resolution = Inheritable::Value(Resolution::MatchDisplay);
        d.ssh.settings.theme = Inheritable::Value("light".into());
        let other_id = other.id;
        dst.upsert(other);
        let before = endpoints(&fx.src, fx.db01);
        let mut copy = fx.src.get(fx.db01).unwrap().clone();
        let old_parent = copy.parent_id;
        pin_inherited(&mut copy, &fx.src, old_parent, &dst, Some(other_id));
        copy.parent_id = Some(other_id);
        let id = copy.id;
        dst.upsert(copy);
        for (a, b) in before.iter().zip(endpoints(&dst, id).iter()) {
            same_values(a, b);
        }
    }

    #[test]
    fn a_folders_descendants_resolve_the_same() {
        let fx = fixture();
        let mut dst = Tree::new();
        let mut other = Node::new_folder("Other", None, "V");
        other.as_folder_mut().unwrap().defaults.ssh.port = Inheritable::Value(10022);
        other.as_folder_mut().unwrap().defaults.ssh.credential = CredRef::Saved(Uuid::new_v4());
        let other_id = other.id;
        dst.upsert(other);
        // Copy Linux (with db01 below it), keeping db01's own settings.
        let mut linux = fx.src.get(fx.linux).unwrap().clone();
        let old_parent = linux.parent_id;
        pin_inherited(&mut linux, &fx.src, old_parent, &dst, Some(other_id));
        linux.parent_id = Some(other_id);
        let linux_id = linux.id;
        dst.upsert(linux);
        let mut db = fx.src.get(fx.db01).unwrap().clone();
        db.parent_id = Some(linux_id);
        let db_id = db.id;
        dst.upsert(db);
        for (a, b) in endpoints(&fx.src, fx.db01)
            .iter()
            .zip(endpoints(&dst, db_id).iter())
        {
            same_values(a, b);
        }
        // The folder's own generic credential is never pinned over.
        let mut set = fx.src.get(fx.prod).unwrap().clone();
        pin_inherited(&mut set, &fx.src, None, &dst, None);
        assert_eq!(
            set.as_folder().unwrap().defaults.credential,
            CredRef::Saved(fx.key_a)
        );
    }

    #[test]
    fn values_the_node_sets_itself_are_left_alone() {
        let fx = fixture();
        let mut copy = fx.src.get(fx.db01).unwrap().clone();
        for ep in copy.as_host_mut().unwrap().endpoints.values_mut() {
            ep.port = Inheritable::Value(1);
            ep.credential = CredRef::None;
        }
        let before = copy.clone();
        let old_parent = copy.parent_id;
        pin_inherited(&mut copy, &fx.src, old_parent, &Tree::new(), None);
        for (a, b) in before
            .as_host()
            .unwrap()
            .endpoints
            .values()
            .zip(copy.as_host().unwrap().endpoints.values())
        {
            assert_eq!(a.port, b.port);
            assert_eq!(a.credential, b.credential);
        }
    }
}

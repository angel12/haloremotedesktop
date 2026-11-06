use serde::{Deserialize, Serialize};

use crate::inherit::{CredRef, Inheritable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Rdp,
    Ssh,
    Vnc,
    ScreenSharing,
    Proxmox,
    /// A GL.iNet or PiKVM KVM. Stored as `pikvm`: `snake_case` alone would give `pi_kvm`.
    #[serde(rename = "pikvm")]
    PiKvm,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
            Protocol::Vnc | Protocol::ScreenSharing => 5900,
            Protocol::Proxmox => 8006,
            Protocol::PiKvm => 443,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    FitWindow,
    MatchDisplay,
    Fixed { width: u32, height: u32 },
}

/// The resolution to use when connecting from an iPhone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhoneResolution {
    SameAsResolution,
    FitWindow,
    MatchDisplay,
    Fixed { width: u32, height: u32 },
}

impl PhoneResolution {
    /// The resolution an iPhone connects at, given the usual one.
    pub fn or(self, normal: Resolution) -> Resolution {
        match self {
            PhoneResolution::SameAsResolution => normal,
            PhoneResolution::FitWindow => Resolution::FitWindow,
            PhoneResolution::MatchDisplay => Resolution::MatchDisplay,
            PhoneResolution::Fixed { width, height } => Resolution::Fixed { width, height },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scaling {
    SmartSizing,
    ActualSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DpiScale {
    /// Pixels at the screen's scale (200% on a Retina Mac or iPad, 300% on iPhone).
    Auto,
    /// Pixels, with Windows scaling at this percentage.
    Percent(u16),
    /// Points at 100%, scaled up locally: the least data.
    LowResolution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDepth {
    Bpp16,
    Bpp24,
    Bpp32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    Local,
    Remote,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VncQuality {
    Low,
    Medium,
    High,
    Lossless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArdAuthMode {
    ArdUser,
    VncPassword,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RdpDisplay {
    pub resolution: Inheritable<Resolution>,
    pub scaling: Inheritable<Scaling>,
    pub dpi_scale: Inheritable<DpiScale>,
    /// Used instead of `resolution` when connecting from an iPhone.
    #[serde(default)]
    pub phone_resolution: Inheritable<PhoneResolution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RdpSettings {
    pub display: RdpDisplay,
    pub color_depth: Inheritable<ColorDepth>,
    pub nla: Inheritable<bool>,
    pub audio: Inheritable<AudioMode>,
    pub clipboard: Inheritable<bool>,
    /// Keyboard layout hint, e.g. "en-US". Built-in default "auto" means use the local layout.
    pub keyboard_layout: Inheritable<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SshSettings {
    pub term_type: Inheritable<String>,
    pub font_family: Inheritable<String>,
    pub font_size: Inheritable<u16>,
    pub theme: Inheritable<String>,
    pub keepalive_secs: Inheritable<u32>,
    /// Command to run after login. Built-in default is empty (none).
    pub initial_command: Inheritable<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VncSettings {
    pub quality: Inheritable<VncQuality>,
    pub view_only: Inheritable<bool>,
    pub clipboard: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
    /// Ask the server to match the window size (ExtendedDesktopSize). Added after
    /// v1 records were written, so it defaults when missing.
    #[serde(default)]
    pub resize_to_window: Inheritable<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenSharingSettings {
    pub auth_mode: Inheritable<ArdAuthMode>,
    pub quality: Inheritable<VncQuality>,
    pub clipboard: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
    /// As for VNC.
    #[serde(default)]
    pub resize_to_window: Inheritable<bool>,
}

/// Which kind of Proxmox guest a console belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestKind {
    Qemu,
    Lxc,
}

/// The guest a Proxmox endpoint opens: a VM or container on one node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxmoxGuest {
    pub node: String,
    pub vmid: u32,
    pub kind: GuestKind,
    /// Display only, from the picker: "web-01 (104)".
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxmoxSettings {
    /// Which guest. Per computer, never inherited; `None` until one is chosen.
    pub guest: Option<ProxmoxGuest>,
    /// The console's display settings, inherited as VNC's are.
    pub console: VncSettings,
}

/// A GL.iNet / PiKVM endpoint's display settings. kvmd has no quality, clipboard
/// or resize controls, so only these two are kept, inherited as VNC's are.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PiKvmSettings {
    pub view_only: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
}

/// An endpoint's own settings. The variant decides the endpoint's protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum ProtocolSettings {
    Rdp(RdpSettings),
    Ssh(SshSettings),
    Vnc(VncSettings),
    ScreenSharing(ScreenSharingSettings),
    Proxmox(ProxmoxSettings),
    #[serde(rename = "pikvm")]
    PiKvm(PiKvmSettings),
}

impl ProtocolSettings {
    pub fn new_default(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Rdp => ProtocolSettings::Rdp(RdpSettings::default()),
            Protocol::Ssh => ProtocolSettings::Ssh(SshSettings::default()),
            Protocol::Vnc => ProtocolSettings::Vnc(VncSettings::default()),
            Protocol::ScreenSharing => {
                ProtocolSettings::ScreenSharing(ScreenSharingSettings::default())
            }
            Protocol::Proxmox => ProtocolSettings::Proxmox(ProxmoxSettings::default()),
            Protocol::PiKvm => ProtocolSettings::PiKvm(PiKvmSettings::default()),
        }
    }

    pub fn protocol(&self) -> Protocol {
        match self {
            ProtocolSettings::Rdp(_) => Protocol::Rdp,
            ProtocolSettings::Ssh(_) => Protocol::Ssh,
            ProtocolSettings::Vnc(_) => Protocol::Vnc,
            ProtocolSettings::ScreenSharing(_) => Protocol::ScreenSharing,
            ProtocolSettings::Proxmox(_) => Protocol::Proxmox,
            ProtocolSettings::PiKvm(_) => Protocol::PiKvm,
        }
    }
}

/// What a folder sets for one protocol.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolDefaults<S> {
    pub credential: CredRef,
    pub port: Inheritable<u16>,
    pub settings: S,
}

/// Everything a folder can hand down to its descendants.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Defaults {
    /// Generic fallback credential for every protocol.
    pub credential: CredRef,
    pub rdp: ProtocolDefaults<RdpSettings>,
    pub ssh: ProtocolDefaults<SshSettings>,
    pub vnc: ProtocolDefaults<VncSettings>,
    pub screen_sharing: ProtocolDefaults<ScreenSharingSettings>,
    /// Added after v1 records were written, so it defaults when missing.
    #[serde(default)]
    pub proxmox: ProtocolDefaults<VncSettings>,
    /// Added with schema 5, so it defaults when missing.
    #[serde(default)]
    pub pikvm: ProtocolDefaults<PiKvmSettings>,
}

impl Defaults {
    pub fn credential_for(&self, protocol: Protocol) -> CredRef {
        match protocol {
            Protocol::Rdp => self.rdp.credential,
            Protocol::Ssh => self.ssh.credential,
            Protocol::Vnc => self.vnc.credential,
            Protocol::ScreenSharing => self.screen_sharing.credential,
            Protocol::Proxmox => self.proxmox.credential,
            Protocol::PiKvm => self.pikvm.credential,
        }
    }

    pub fn port_for(&self, protocol: Protocol) -> &Inheritable<u16> {
        match protocol {
            Protocol::Rdp => &self.rdp.port,
            Protocol::Ssh => &self.ssh.port,
            Protocol::Vnc => &self.vnc.port,
            Protocol::ScreenSharing => &self.screen_sharing.port,
            Protocol::Proxmox => &self.proxmox.port,
            Protocol::PiKvm => &self.pikvm.port,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn records_written_before_resize_to_window_still_load() {
        let old = r#"{"protocol":"vnc","quality":{"mode":"inherit"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
        let ProtocolSettings::Vnc(v) = serde_json::from_str::<ProtocolSettings>(old).unwrap()
        else {
            panic!("not vnc");
        };
        assert_eq!(v.resize_to_window, Inheritable::Inherit);
        let old = r#"{"protocol":"screen_sharing","auth_mode":{"mode":"inherit"},"quality":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
        let ProtocolSettings::ScreenSharing(s) =
            serde_json::from_str::<ProtocolSettings>(old).unwrap()
        else {
            panic!("not screen sharing");
        };
        assert_eq!(s.resize_to_window, Inheritable::Inherit);
    }

    #[test]
    fn records_written_before_phone_resolution_still_load() {
        let old = r#"{"resolution":{"mode":"inherit"},"scaling":{"mode":"inherit"},"dpi_scale":{"mode":"inherit"}}"#;
        let d = serde_json::from_str::<RdpDisplay>(old).unwrap();
        assert_eq!(d.phone_resolution, Inheritable::Inherit);
    }

    #[test]
    fn phone_resolution_falls_back_to_resolution() {
        let normal = Resolution::FitWindow;
        assert_eq!(PhoneResolution::SameAsResolution.or(normal), normal);
        assert_eq!(
            PhoneResolution::Fixed {
                width: 1920,
                height: 1080
            }
            .or(normal),
            Resolution::Fixed {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            PhoneResolution::MatchDisplay.or(normal),
            Resolution::MatchDisplay
        );
    }

    #[test]
    fn dpi_scale_names_round_trip() {
        for (scale, json) in [
            (DpiScale::Auto, r#""auto""#),
            (DpiScale::Percent(150), r#"{"percent":150}"#),
            (DpiScale::LowResolution, r#""low_resolution""#),
        ] {
            assert_eq!(serde_json::to_string(&scale).unwrap(), json);
            assert_eq!(serde_json::from_str::<DpiScale>(json).unwrap(), scale);
        }
    }

    #[test]
    fn a_pikvm_endpoint_round_trips_under_the_pikvm_key() {
        let s = ProtocolSettings::PiKvm(PiKvmSettings {
            view_only: Inheritable::Value(true),
            scaling: Inheritable::Value(Scaling::ActualSize),
        });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""protocol":"pikvm""#));
        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
        assert_eq!(
            serde_json::to_string(&Protocol::PiKvm).unwrap(),
            r#""pikvm""#
        );
        assert_eq!(
            serde_json::from_str::<Protocol>(r#""pikvm""#).unwrap(),
            Protocol::PiKvm
        );
    }

    #[test]
    fn defaults_written_before_pikvm_still_load() {
        let mut v = serde_json::to_value(Defaults::default()).unwrap();
        v.as_object_mut().unwrap().remove("pikvm").unwrap();
        let d = serde_json::from_value::<Defaults>(v).unwrap();
        assert_eq!(d.pikvm, ProtocolDefaults::default());
    }

    #[test]
    fn default_ports() {
        assert_eq!(Protocol::Rdp.default_port(), 3389);
        assert_eq!(Protocol::Ssh.default_port(), 22);
        assert_eq!(Protocol::Vnc.default_port(), 5900);
        assert_eq!(Protocol::ScreenSharing.default_port(), 5900);
        assert_eq!(Protocol::Proxmox.default_port(), 8006);
        assert_eq!(Protocol::PiKvm.default_port(), 443);
    }

    #[test]
    fn new_default_matches_protocol() {
        for p in [
            Protocol::Rdp,
            Protocol::Ssh,
            Protocol::Vnc,
            Protocol::ScreenSharing,
            Protocol::Proxmox,
            Protocol::PiKvm,
        ] {
            assert_eq!(ProtocolSettings::new_default(p).protocol(), p);
        }
    }

    #[test]
    fn settings_roundtrip_with_protocol_tag() {
        let mut rdp = RdpSettings::default();
        rdp.display.resolution = Inheritable::Value(Resolution::Fixed {
            width: 1920,
            height: 1080,
        });
        let s = ProtocolSettings::Rdp(rdp);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""protocol":"rdp""#));
        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
    }

    #[test]
    fn defaults_lookup_by_protocol() {
        let id = Uuid::new_v4();
        let mut d = Defaults::default();
        d.ssh.credential = CredRef::Saved(id);
        d.ssh.port = Inheritable::Value(2222);
        assert_eq!(d.credential_for(Protocol::Ssh), CredRef::Saved(id));
        assert_eq!(d.credential_for(Protocol::Rdp), CredRef::Inherit);
        assert_eq!(d.port_for(Protocol::Ssh), &Inheritable::Value(2222));
        assert_eq!(d.port_for(Protocol::Vnc), &Inheritable::Inherit);
    }

    #[test]
    fn defaults_written_before_proxmox_still_load() {
        let old = r#"{"credential":{"mode":"inherit"},
            "rdp":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"display":{"resolution":{"mode":"inherit"},"scaling":{"mode":"inherit"},"dpi_scale":{"mode":"inherit"}},"color_depth":{"mode":"inherit"},"nla":{"mode":"inherit"},"audio":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"keyboard_layout":{"mode":"inherit"}}},
            "ssh":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"term_type":{"mode":"inherit"},"font_family":{"mode":"inherit"},"font_size":{"mode":"inherit"},"theme":{"mode":"inherit"},"keepalive_secs":{"mode":"inherit"},"initial_command":{"mode":"inherit"}}},
            "vnc":{"credential":{"mode":"inherit"},"port":{"mode":"value","value":5901},"settings":{"quality":{"mode":"inherit"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}},
            "screen_sharing":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"auth_mode":{"mode":"inherit"},"quality":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}}}"#;
        let d: Defaults = serde_json::from_str(old).unwrap();
        assert_eq!(d.proxmox, ProtocolDefaults::default());
        assert_eq!(d.vnc.port, Inheritable::Value(5901));
    }

    #[test]
    fn a_vnc_record_still_loads_beside_the_proxmox_variant() {
        // An endpoint written by an older app (no Proxmox anywhere) is unchanged.
        let old = r#"{"protocol":"vnc","quality":{"mode":"value","value":"low"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
        let s = serde_json::from_str::<ProtocolSettings>(old).unwrap();
        assert_eq!(s.protocol(), Protocol::Vnc);
    }

    #[test]
    fn proxmox_settings_round_trip_with_snake_case_names() {
        let s = ProtocolSettings::Proxmox(ProxmoxSettings {
            guest: Some(ProxmoxGuest {
                node: "pve1".into(),
                vmid: 104,
                kind: GuestKind::Lxc,
                name: Some("web-01 (104)".into()),
            }),
            console: VncSettings::default(),
        });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""protocol":"proxmox""#));
        assert!(json.contains(r#""kind":"lxc""#));
        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
        assert_eq!(
            serde_json::to_string(&GuestKind::Qemu).unwrap(),
            r#""qemu""#
        );
        assert_eq!(
            serde_json::to_string(&Protocol::Proxmox).unwrap(),
            r#""proxmox""#
        );
    }

    #[test]
    fn defaults_lookup_covers_proxmox() {
        let id = Uuid::new_v4();
        let mut d = Defaults::default();
        d.proxmox.credential = CredRef::Saved(id);
        d.proxmox.port = Inheritable::Value(8007);
        assert_eq!(d.credential_for(Protocol::Proxmox), CredRef::Saved(id));
        assert_eq!(d.port_for(Protocol::Proxmox), &Inheritable::Value(8007));
        assert_eq!(d.credential_for(Protocol::Vnc), CredRef::Inherit);
    }

    #[test]
    fn unknown_keys_are_ignored_when_reading_defaults() {
        // Parse check only: no model struct denies unknown fields, so a
        // `Defaults` with a key this build doesn't know still loads. That is
        // not enough for a folder: an older app drops the unknown key when it
        // re-saves the folder, so `node_schema` raises such a folder to 3.
        let json = serde_json::to_string(&Defaults::default()).unwrap();
        assert!(json.contains(r#""proxmox""#));
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v["added_by_a_future_app"] = serde_json::json!(1);
        assert!(serde_json::from_value::<Defaults>(v).is_ok());
    }
}

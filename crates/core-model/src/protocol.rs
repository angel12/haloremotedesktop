use serde::{Deserialize, Serialize};

use crate::inherit::{CredRef, Inheritable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Rdp,
    Ssh,
    Vnc,
    ScreenSharing,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
            Protocol::Vnc | Protocol::ScreenSharing => 5900,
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

/// An endpoint's own settings. The variant decides the endpoint's protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum ProtocolSettings {
    Rdp(RdpSettings),
    Ssh(SshSettings),
    Vnc(VncSettings),
    ScreenSharing(ScreenSharingSettings),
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
        }
    }

    pub fn protocol(&self) -> Protocol {
        match self {
            ProtocolSettings::Rdp(_) => Protocol::Rdp,
            ProtocolSettings::Ssh(_) => Protocol::Ssh,
            ProtocolSettings::Vnc(_) => Protocol::Vnc,
            ProtocolSettings::ScreenSharing(_) => Protocol::ScreenSharing,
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
}

impl Defaults {
    pub fn credential_for(&self, protocol: Protocol) -> CredRef {
        match protocol {
            Protocol::Rdp => self.rdp.credential,
            Protocol::Ssh => self.ssh.credential,
            Protocol::Vnc => self.vnc.credential,
            Protocol::ScreenSharing => self.screen_sharing.credential,
        }
    }

    pub fn port_for(&self, protocol: Protocol) -> &Inheritable<u16> {
        match protocol {
            Protocol::Rdp => &self.rdp.port,
            Protocol::Ssh => &self.ssh.port,
            Protocol::Vnc => &self.vnc.port,
            Protocol::ScreenSharing => &self.screen_sharing.port,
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
    fn default_ports() {
        assert_eq!(Protocol::Rdp.default_port(), 3389);
        assert_eq!(Protocol::Ssh.default_port(), 22);
        assert_eq!(Protocol::Vnc.default_port(), 5900);
        assert_eq!(Protocol::ScreenSharing.default_port(), 5900);
    }

    #[test]
    fn new_default_matches_protocol() {
        for p in [
            Protocol::Rdp,
            Protocol::Ssh,
            Protocol::Vnc,
            Protocol::ScreenSharing,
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
}

//! A graphical connection's display settings, from its effective values in the
//! inspector model (`rdp.*`, `vnc.*`, `screen_sharing.*`, `proxmox.*`,
//! `pikvm.*`), and the remote desktop size they ask for. Follows the Mac app's
//! `GraphicalSettings` and `RdpDisplay`.

use halo_ffi::{FieldValue, HaloCore, ProtocolTag, Target};
use iced::Size;

/// RDP's desktop resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    FitWindow,
    MatchDisplay,
    Fixed(u32, u32),
}

/// The scale Windows draws at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dpi {
    /// The screen's, 100–500% (100% for a fixed resolution).
    Auto,
    Percent(u32),
    /// 100%, with the desktop sized in logical pixels.
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySettings {
    /// Draw at one remote pixel per screen pixel, rather than fit to the tab.
    pub actual_size: bool,
    /// VNC, Screen Sharing, Proxmox: ask the remote to follow the tab's size.
    pub resize_to_window: bool,
    pub clipboard: bool,
    /// The session ignores input (VNC, Proxmox, KVM).
    pub view_only: bool,
    /// RDP: sound plays here (`rdp.audio` "local").
    pub plays_sound: bool,
    /// RDP: the keyboard layout setting; "auto" is this computer's.
    pub keyboard_layout: String,
    pub resolution: Resolution,
    pub dpi: Dpi,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            actual_size: false,
            resize_to_window: true,
            clipboard: true,
            view_only: false,
            plays_sound: true,
            keyboard_layout: "auto".into(),
            resolution: Resolution::FitWindow,
            dpi: Dpi::Auto,
        }
    }
}

/// The inspector key of a protocol's display mode setting.
pub fn scaling_key(protocol: ProtocolTag) -> Option<&'static str> {
    Some(match protocol {
        ProtocolTag::Rdp => "rdp.scaling",
        ProtocolTag::Vnc => "vnc.scaling",
        ProtocolTag::ScreenSharing => "screen_sharing.scaling",
        ProtocolTag::Proxmox => "proxmox.scaling",
        ProtocolTag::PiKvm => "pikvm.scaling",
        ProtocolTag::Ssh => return None,
    })
}

/// RDP's Display Control limits: each side 200–8192, the width even.
pub fn fit(width: u32, height: u32) -> (u32, u32) {
    (width.clamp(200, 8192) & !1, height.clamp(200, 8192))
}

impl DisplaySettings {
    /// The connection's effective settings; defaults where the model is missing.
    pub fn read(core: &HaloCore, host: &str, endpoint: &str) -> Self {
        let mut s = Self::default();
        let Ok(model) = core.inspector(Target::Endpoint {
            host: host.to_owned(),
            endpoint: endpoint.to_owned(),
        }) else {
            return s;
        };
        for field in model.sections.iter().flat_map(|sec| &sec.fields) {
            let Some((proto, key)) = field.key.split_once('.') else {
                continue;
            };
            if !["rdp", "vnc", "screen_sharing", "proxmox", "pikvm"].contains(&proto) {
                continue;
            }
            match (key, &field.value) {
                ("scaling", FieldValue::Choice { id }) => s.actual_size = id == "actual_size",
                ("resize_to_window", FieldValue::Bool { value }) => s.resize_to_window = *value,
                ("clipboard", FieldValue::Bool { value }) => s.clipboard = *value,
                ("view_only", FieldValue::Bool { value }) => s.view_only = *value,
                ("audio", FieldValue::Choice { id }) => s.plays_sound = id == "local",
                ("keyboard_layout", FieldValue::Text { value }) => {
                    s.keyboard_layout = value.clone();
                }
                (
                    "resolution",
                    FieldValue::Resolution {
                        mode,
                        width,
                        height,
                    },
                ) => {
                    s.resolution = match mode.as_str() {
                        "match_display" => Resolution::MatchDisplay,
                        "fixed" => Resolution::Fixed(*width, *height),
                        _ => Resolution::FitWindow,
                    };
                }
                ("dpi_scale", FieldValue::Choice { id }) => {
                    s.dpi = match id.as_str() {
                        "low_resolution" => Dpi::Low,
                        n => n.parse().map_or(Dpi::Auto, Dpi::Percent),
                    };
                }
                _ => {}
            }
        }
        s
    }

    /// Windows' scale for a screen scale factor.
    fn percent(&self, scale: f32) -> u32 {
        match self.dpi {
            Dpi::Percent(n) => n,
            Dpi::Low => 100,
            Dpi::Auto if matches!(self.resolution, Resolution::Fixed(..)) => 100,
            Dpi::Auto => ((scale * 100.0).round() as u32).clamp(100, 500),
        }
    }

    /// An RDP desktop covering `pixels` (logical points at Low resolution).
    fn desktop(&self, pixels: Size, scale: f32) -> (u32, u32) {
        let k = if self.dpi == Dpi::Low && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let round = |v: f32| (v / k).round().max(1.0) as u32;
        fit(round(pixels.width), round(pixels.height))
    }

    /// The size a new session asks for: `view` and `screen` in logical pixels.
    pub fn first(
        &self,
        protocol: ProtocolTag,
        view: Size,
        screen: Option<Size>,
        scale: f32,
    ) -> (u32, u32, u32) {
        let pixels = |s: Size| Size::new(s.width * scale, s.height * scale);
        match protocol {
            ProtocolTag::Rdp => {
                let (w, h) = match self.resolution {
                    Resolution::FitWindow => self.desktop(pixels(view), scale),
                    Resolution::MatchDisplay => self.desktop(pixels(screen.unwrap_or(view)), scale),
                    Resolution::Fixed(w, h) => fit(w, h),
                };
                (w, h, self.percent(scale))
            }
            _ => {
                let p = pixels(view);
                (p.width.round() as u32, p.height.round() as u32, 100)
            }
        }
    }

    /// Reopening a Match Display tab must preserve the monitor dimensions
    /// used to open it. A resize event only reports the tab's viewport.
    pub fn reopen(
        &self,
        protocol: ProtocolTag,
        view: Size,
        scale: f32,
        open: &mut halo_ffi::GraphicalOpen,
    ) {
        if protocol == ProtocolTag::Rdp && self.resolution == Resolution::MatchDisplay {
            return;
        }
        (open.width, open.height, open.scale_percent) = self.first(protocol, view, None, scale);
    }

    /// A live resize for a tab of `view` logical pixels, if the desktop follows it.
    pub fn request(
        &self,
        protocol: ProtocolTag,
        view: Size,
        scale: f32,
    ) -> Option<(u32, u32, u32)> {
        let follows = match protocol {
            ProtocolTag::Rdp => self.resolution == Resolution::FitWindow,
            ProtocolTag::PiKvm => false,
            _ => self.resize_to_window,
        };
        follows.then(|| self.first(protocol, view, None, scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdp_follows_the_window_unless_fixed_or_matching_the_display() {
        let mut s = DisplaySettings::default();
        let view = Size::new(1000.5, 700.0);
        assert_eq!(
            s.first(ProtocolTag::Rdp, view, None, 2.0),
            (2000, 1400, 200)
        );
        assert_eq!(
            s.request(ProtocolTag::Rdp, view, 1.0),
            Some((1000, 700, 100))
        );

        s.resolution = Resolution::Fixed(1281, 720);
        assert_eq!(s.first(ProtocolTag::Rdp, view, None, 2.0), (1280, 720, 100));
        assert_eq!(s.request(ProtocolTag::Rdp, view, 1.0), None);

        s.resolution = Resolution::MatchDisplay;
        let screen = Some(Size::new(1920.0, 1200.0));
        assert_eq!(
            s.first(ProtocolTag::Rdp, view, screen, 1.5),
            (2880, 1800, 150)
        );
    }

    #[test]
    fn reopening_retains_monitor_size_but_fit_window_tracks_the_view() {
        let mut open = halo_ffi::GraphicalOpen {
            width: 2880,
            height: 1800,
            scale_percent: 150,
            keyboard_layout: "auto".into(),
            phone: false,
        };
        let mut settings = DisplaySettings {
            resolution: Resolution::MatchDisplay,
            ..Default::default()
        };
        let view = Size::new(800.0, 600.0);
        settings.reopen(ProtocolTag::Rdp, view, 1.0, &mut open);
        assert_eq!(
            (open.width, open.height, open.scale_percent),
            (2880, 1800, 150)
        );
        settings.resolution = Resolution::FitWindow;
        settings.reopen(ProtocolTag::Rdp, view, 1.0, &mut open);
        assert_eq!(
            (open.width, open.height, open.scale_percent),
            (800, 600, 100)
        );
    }

    #[test]
    fn scaling_choices_and_low_resolution() {
        let view = Size::new(800.0, 600.0);
        let mut s = DisplaySettings {
            dpi: Dpi::Percent(125),
            ..DisplaySettings::default()
        };
        assert_eq!(s.first(ProtocolTag::Rdp, view, None, 2.0).2, 125);
        s.dpi = Dpi::Low;
        // Logical points at 100%: the same size as at scale 1.
        assert_eq!(s.first(ProtocolTag::Rdp, view, None, 2.0), (800, 600, 100));
        assert_eq!(
            s.first(ProtocolTag::Rdp, Size::new(50.0, 50.0), None, 1.0)
                .0,
            200
        );
    }

    #[test]
    fn vnc_resizes_only_when_asked_and_kvms_never() {
        let view = Size::new(800.0, 600.0);
        let mut s = DisplaySettings::default();
        assert_eq!(
            s.request(ProtocolTag::Vnc, view, 1.5),
            Some((1200, 900, 100))
        );
        s.resize_to_window = false;
        assert_eq!(s.request(ProtocolTag::Vnc, view, 1.5), None);
        assert_eq!(
            DisplaySettings::default().request(ProtocolTag::PiKvm, view, 1.0),
            None
        );
    }

    #[test]
    fn settings_are_read_from_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let registry =
            halo_ffi::VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let entry = registry.create_local("T".into()).unwrap();
        let core = registry.core(entry.id).unwrap();
        core.create_vault("correct horse battery staple 42".into())
            .unwrap();
        let host = core
            .create_host(
                None,
                "pc".into(),
                "10.0.0.9".into(),
                vec![ProtocolTag::Rdp],
                halo_ffi::Position::End,
            )
            .unwrap();
        let endpoint = core.node(host.clone()).unwrap().endpoints[0].id.clone();
        assert_eq!(
            DisplaySettings::read(&core, &host, &endpoint),
            DisplaySettings::default()
        );
        let target = Target::Endpoint {
            host: host.clone(),
            endpoint: endpoint.clone(),
        };
        let set = |key: &str, value| {
            core.set_field(
                target.clone(),
                key.into(),
                halo_ffi::FieldInput::Set { value },
            )
            .unwrap();
        };
        set(
            "rdp.resolution",
            FieldValue::Resolution {
                mode: "fixed".into(),
                width: 1600,
                height: 900,
            },
        );
        set("rdp.dpi_scale", FieldValue::Choice { id: "150".into() });
        set("rdp.audio", FieldValue::Choice { id: "off".into() });
        set(
            "rdp.scaling",
            FieldValue::Choice {
                id: "actual_size".into(),
            },
        );
        let s = DisplaySettings::read(&core, &host, &endpoint);
        assert_eq!(s.resolution, Resolution::Fixed(1600, 900));
        assert_eq!(s.dpi, Dpi::Percent(150));
        assert!(!s.plays_sound && s.actual_size);
    }
}

use std::collections::BTreeMap;

use halo_core_model::{
    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale, EffectivePiKvm,
    EffectiveProxmox, EffectiveRdp, EffectiveScreenSharing, EffectiveSettings, EffectiveSsh,
    EffectiveVnc, GuestKind, Inheritable, Node, NodeKind, Origin, PhoneResolution, PiKvmSettings,
    Protocol, ProtocolSettings, ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Resolved,
    Scaling, ScreenSharingSettings, SshSettings, Tree, VncQuality, VncSettings,
};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::tree::{parse_id, update_node, ProtocolTag};

// ---------- UniFFI types ----------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Target {
    Node { id: String },
    Endpoint { host: String, endpoint: String },
    FolderProtocol { id: String, protocol: ProtocolTag },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorModel {
    pub title: String,
    pub sections: Vec<InspectorSection>,
    pub links: Vec<InspectorLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorSection {
    pub id: String,
    pub title: String,
    pub fields: Vec<FieldModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InspectorLink {
    pub title: String,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FieldModel {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    pub value: FieldValue,
    pub origin: OriginModel,
    pub inheritable: bool,
    pub overridden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChoiceOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldKind {
    Text {
        multiline: bool,
        placeholder: String,
    },
    Integer {
        min: i64,
        max: i64,
    },
    Toggle,
    Choice {
        options: Vec<ChoiceOption>,
    },
    /// A size; `same_as_resolution` adds the "same_as_resolution" mode
    /// (`rdp.phone_resolution`).
    Resolution {
        same_as_resolution: bool,
    },
    Tags,
    /// The `credential` field. Change it with `set_credential`, not `set_field`.
    Credential,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldValue {
    Text {
        value: String,
    },
    Integer {
        value: i64,
    },
    Bool {
        value: bool,
    },
    Choice {
        id: String,
    },
    Resolution {
        mode: String,
        width: u32,
        height: u32,
    },
    Tags {
        values: Vec<String>,
    },
    Credential {
        choice: CredChoice,
        name: Option<String>,
    },
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum OriginModel {
    Own,
    Host,
    Folder { id: String, name: String },
    BuiltIn,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FieldInput {
    Set { value: FieldValue },
    Inherit,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CredChoice {
    Inherit,
    Saved { id: String },
    Prompt,
    NoCredential,
}

/// Which kind of Proxmox guest (`GuestKind` across the FFI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GuestKindRecord {
    Qemu,
    Lxc,
}

/// The guest a Proxmox endpoint opens. `name` is display only.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProxmoxGuestRecord {
    pub node: String,
    pub vmid: u32,
    pub kind: GuestKindRecord,
    pub name: Option<String>,
}

impl From<GuestKind> for GuestKindRecord {
    fn from(k: GuestKind) -> Self {
        match k {
            GuestKind::Qemu => Self::Qemu,
            GuestKind::Lxc => Self::Lxc,
        }
    }
}

impl From<GuestKindRecord> for GuestKind {
    fn from(k: GuestKindRecord) -> Self {
        match k {
            GuestKindRecord::Qemu => Self::Qemu,
            GuestKindRecord::Lxc => Self::Lxc,
        }
    }
}

impl From<&ProxmoxGuest> for ProxmoxGuestRecord {
    fn from(g: &ProxmoxGuest) -> Self {
        Self {
            node: g.node.clone(),
            vmid: g.vmid,
            kind: g.kind.into(),
            name: g.name.clone(),
        }
    }
}

// ---------- conversions ----------

fn bad_value() -> HaloError {
    HaloError::invalid("That value isn't allowed here.")
}

fn origin_model(tree: &Tree, origin: Origin) -> OriginModel {
    match origin {
        Origin::Own => OriginModel::Own,
        Origin::Host => OriginModel::Host,
        Origin::BuiltIn => OriginModel::BuiltIn,
        Origin::Folder(id) => OriginModel::Folder {
            id: id.to_string(),
            name: tree.get(id).map(|n| n.name.clone()).unwrap_or_default(),
        },
    }
}

fn cred_choice(c: CredRef) -> CredChoice {
    match c {
        CredRef::Inherit => CredChoice::Inherit,
        CredRef::Saved(id) => CredChoice::Saved { id: id.to_string() },
        CredRef::Prompt => CredChoice::Prompt,
        CredRef::None => CredChoice::NoCredential,
    }
}

fn cred_ref(
    c: &CredChoice,
    credentials: &BTreeMap<Uuid, Credential>,
) -> Result<CredRef, HaloError> {
    Ok(match c {
        CredChoice::Inherit => CredRef::Inherit,
        CredChoice::Prompt => CredRef::Prompt,
        CredChoice::NoCredential => CredRef::None,
        CredChoice::Saved { id } => {
            let id = parse_id(id)?;
            if !credentials.contains_key(&id) {
                return Err(HaloError::not_found());
            }
            CredRef::Saved(id)
        }
    })
}

/// A setting value that can cross the FFI as a `FieldValue`.
trait Conv: Sized {
    fn to_value(&self) -> FieldValue;
    fn from_value(v: &FieldValue) -> Option<Self>;
}

impl Conv for bool {
    fn to_value(&self) -> FieldValue {
        FieldValue::Bool { value: *self }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Bool { value } => Some(*value),
            _ => None,
        }
    }
}

impl Conv for u16 {
    fn to_value(&self) -> FieldValue {
        FieldValue::Integer {
            value: i64::from(*self),
        }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Integer { value } => u16::try_from(*value).ok(),
            _ => None,
        }
    }
}

impl Conv for u32 {
    fn to_value(&self) -> FieldValue {
        FieldValue::Integer {
            value: i64::from(*self),
        }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Integer { value } => u32::try_from(*value).ok(),
            _ => None,
        }
    }
}

impl Conv for String {
    fn to_value(&self) -> FieldValue {
        FieldValue::Text {
            value: self.clone(),
        }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Text { value } => Some(value.trim().to_owned()),
            _ => None,
        }
    }
}

impl Conv for Resolution {
    fn to_value(&self) -> FieldValue {
        let (mode, width, height) = match self {
            Resolution::FitWindow => ("fit_window", 0, 0),
            Resolution::MatchDisplay => ("match_display", 0, 0),
            Resolution::Fixed { width, height } => ("fixed", *width, *height),
        };
        FieldValue::Resolution {
            mode: mode.into(),
            width,
            height,
        }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        match v {
            FieldValue::Resolution {
                mode,
                width,
                height,
            } => match mode.as_str() {
                "fit_window" => Some(Resolution::FitWindow),
                "match_display" => Some(Resolution::MatchDisplay),
                "fixed" if (640..=8192).contains(width) && (480..=8192).contains(height) => {
                    Some(Resolution::Fixed {
                        width: *width,
                        height: *height,
                    })
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl Conv for PhoneResolution {
    fn to_value(&self) -> FieldValue {
        match self {
            PhoneResolution::SameAsResolution => FieldValue::Resolution {
                mode: "same_as_resolution".into(),
                width: 0,
                height: 0,
            },
            other => other.or(Resolution::FitWindow).to_value(),
        }
    }
    fn from_value(v: &FieldValue) -> Option<Self> {
        if let FieldValue::Resolution { mode, .. } = v {
            if mode == "same_as_resolution" {
                return Some(PhoneResolution::SameAsResolution);
            }
        }
        Some(match Resolution::from_value(v)? {
            Resolution::FitWindow => PhoneResolution::FitWindow,
            Resolution::MatchDisplay => PhoneResolution::MatchDisplay,
            Resolution::Fixed { width, height } => PhoneResolution::Fixed { width, height },
        })
    }
}

/// Implements `Conv` for a fieldless enum and an options list for its choice field.
macro_rules! choice {
    ($ty:ty, $options:ident, [$(($variant:expr, $id:literal, $label:literal)),+ $(,)?]) => {
        impl Conv for $ty {
            fn to_value(&self) -> FieldValue {
                $(if *self == $variant { return FieldValue::Choice { id: $id.into() }; })+
                FieldValue::Empty
            }
            fn from_value(v: &FieldValue) -> Option<Self> {
                match v {
                    FieldValue::Choice { id } => match id.as_str() {
                        $($id => Some($variant),)+
                        _ => None,
                    },
                    _ => None,
                }
            }
        }
        fn $options() -> Vec<ChoiceOption> {
            vec![$(ChoiceOption { id: $id.into(), label: $label.into() }),+]
        }
    };
}

choice!(
    Scaling,
    scaling_options,
    [
        (Scaling::SmartSizing, "smart_sizing", "Smart sizing"),
        (Scaling::ActualSize, "actual_size", "Actual size"),
    ]
);
choice!(
    DpiScale,
    dpi_options,
    [
        (DpiScale::Auto, "auto", "Auto"),
        (DpiScale::Percent(100), "100", "100%"),
        (DpiScale::Percent(125), "125", "125%"),
        (DpiScale::Percent(150), "150", "150%"),
        (DpiScale::Percent(175), "175", "175%"),
        (DpiScale::Percent(200), "200", "200%"),
        (DpiScale::Percent(300), "300", "300%"),
        (DpiScale::LowResolution, "low_resolution", "Low resolution"),
    ]
);
choice!(
    ColorDepth,
    color_depth_options,
    [
        (ColorDepth::Bpp16, "bpp16", "16-bit"),
        (ColorDepth::Bpp24, "bpp24", "24-bit"),
        (ColorDepth::Bpp32, "bpp32", "32-bit"),
    ]
);
choice!(
    AudioMode,
    audio_options,
    [
        (AudioMode::Local, "local", "Play on this device"),
        (AudioMode::Remote, "remote", "Play on the remote computer"),
        (AudioMode::Off, "off", "Off"),
    ]
);
choice!(
    VncQuality,
    quality_options,
    [
        (VncQuality::Low, "low", "Low"),
        (VncQuality::Medium, "medium", "Medium"),
        (VncQuality::High, "high", "High"),
        (VncQuality::Lossless, "lossless", "Lossless"),
    ]
);
choice!(
    ArdAuthMode,
    ard_options,
    [
        (
            ArdAuthMode::ArdUser,
            "ard_user",
            "Mac user name and password"
        ),
        (ArdAuthMode::VncPassword, "vnc_password", "VNC password"),
    ]
);

fn text(placeholder: &str) -> FieldKind {
    FieldKind::Text {
        multiline: false,
        placeholder: placeholder.into(),
    }
}

fn choice_kind(options: Vec<ChoiceOption>) -> FieldKind {
    FieldKind::Choice { options }
}

// ---------- settings tables ----------

trait SettingField<S, E> {
    fn key(&self) -> &'static str;
    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel;
    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError>;
}

struct Field<S, E, T> {
    key: &'static str,
    label: &'static str,
    kind: fn() -> FieldKind,
    valid: fn(&T) -> bool,
    get: fn(&S) -> &Inheritable<T>,
    get_mut: fn(&mut S) -> &mut Inheritable<T>,
    eff: fn(&E) -> &Resolved<T>,
}

impl<S, E, T: Conv> SettingField<S, E> for Field<S, E, T> {
    fn key(&self) -> &'static str {
        self.key
    }

    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel {
        let resolved = (self.eff)(eff);
        FieldModel {
            key: self.key.into(),
            label: self.label.into(),
            kind: (self.kind)(),
            value: resolved.value.to_value(),
            origin: origin_model(tree, resolved.origin),
            inheritable: true,
            overridden: matches!((self.get)(own), Inheritable::Value(_)),
        }
    }

    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError> {
        let slot = (self.get_mut)(own);
        *slot = match input {
            FieldInput::Inherit => Inheritable::Inherit,
            FieldInput::Set { value } => {
                let v = T::from_value(value).ok_or_else(bad_value)?;
                if !(self.valid)(&v) {
                    return Err(bad_value());
                }
                Inheritable::Value(v)
            }
        };
        Ok(())
    }
}

macro_rules! field {
    ($key:literal, $label:literal, $kind:expr, $valid:expr, $S:ty, $E:ty, $($path:ident).+ ; $($eff:ident).+) => {
        Box::new(Field::<$S, $E, _> {
            key: $key,
            label: $label,
            kind: || $kind,
            valid: $valid,
            get: |s| &s.$($path).+,
            get_mut: |s| &mut s.$($path).+,
            eff: |e| &e.$($eff).+,
        }) as Box<dyn SettingField<$S, $E>>
    };
}

fn any<T>(_: &T) -> bool {
    true
}

type Fields<S, E> = Vec<Box<dyn SettingField<S, E>>>;

/// The terminal themes the app ships (`TerminalTheme` in Swift).
fn theme_options() -> Vec<ChoiceOption> {
    [
        ("dark", "Dark"),
        ("default", "Match system"),
        ("solarized-dark", "Solarized Dark"),
        ("solarized-light", "Solarized Light"),
        ("dracula", "Dracula"),
    ]
    .into_iter()
    .map(|(id, label)| ChoiceOption {
        id: id.into(),
        label: label.into(),
    })
    .collect()
}

fn is_theme(s: &String) -> bool {
    theme_options().iter().any(|o| o.id == *s)
}

/// A free-text setting shown and set as a choice among known values. A stored
/// value outside the list (say, from a newer version) still shows, as its id.
struct TextChoice<S, E> {
    inner: Box<dyn SettingField<S, E>>,
    options: fn() -> Vec<ChoiceOption>,
}

impl<S, E> SettingField<S, E> for TextChoice<S, E> {
    fn key(&self) -> &'static str {
        self.inner.key()
    }

    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel {
        let mut model = self.inner.model(own, eff, tree);
        model.kind = FieldKind::Choice {
            options: (self.options)(),
        };
        if let FieldValue::Text { value } = &model.value {
            model.value = FieldValue::Choice { id: value.clone() };
        }
        model
    }

    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError> {
        let input = match input {
            FieldInput::Set {
                value: FieldValue::Choice { id },
            } => FieldInput::Set {
                value: FieldValue::Text { value: id.clone() },
            },
            other => other.clone(),
        };
        self.inner.set(own, &input)
    }
}

fn rdp_fields() -> Fields<RdpSettings, EffectiveRdp> {
    vec![
        field!("rdp.resolution", "Resolution", FieldKind::Resolution { same_as_resolution: false }, any, RdpSettings, EffectiveRdp, display.resolution; resolution),
        field!("rdp.phone_resolution", "Resolution on iPhone", FieldKind::Resolution { same_as_resolution: true }, any, RdpSettings, EffectiveRdp, display.phone_resolution; phone_resolution),
        field!("rdp.scaling", "Scaling", choice_kind(scaling_options()), any, RdpSettings, EffectiveRdp, display.scaling; scaling),
        field!("rdp.dpi_scale", "Display scaling", choice_kind(dpi_options()), any, RdpSettings, EffectiveRdp, display.dpi_scale; dpi_scale),
        field!("rdp.color_depth", "Color depth", choice_kind(color_depth_options()), any, RdpSettings, EffectiveRdp, color_depth; color_depth),
        field!("rdp.nla", "Network Level Authentication", FieldKind::Toggle, any, RdpSettings, EffectiveRdp, nla; nla),
        field!("rdp.audio", "Audio", choice_kind(audio_options()), any, RdpSettings, EffectiveRdp, audio; audio),
        field!("rdp.clipboard", "Share clipboard", FieldKind::Toggle, any, RdpSettings, EffectiveRdp, clipboard; clipboard),
        field!("rdp.keyboard_layout", "Keyboard layout", text("auto"), any, RdpSettings, EffectiveRdp, keyboard_layout; keyboard_layout),
    ]
}

fn ssh_fields() -> Fields<SshSettings, EffectiveSsh> {
    vec![
        field!("ssh.term_type", "Terminal type", text("xterm-256color"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, term_type; term_type),
        field!("ssh.font_family", "Font", text("SF Mono"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, font_family; font_family),
        field!("ssh.font_size", "Font size", FieldKind::Integer { min: 6, max: 72 }, |v: &u16| (6..=72).contains(v), SshSettings, EffectiveSsh, font_size; font_size),
        Box::new(TextChoice {
            inner: field!("ssh.theme", "Theme", text("dark"), is_theme, SshSettings, EffectiveSsh, theme; theme),
            options: theme_options,
        }),
        field!("ssh.keepalive_secs", "Keep-alive (seconds)", FieldKind::Integer { min: 0, max: 3600 }, |v: &u32| *v <= 3600, SshSettings, EffectiveSsh, keepalive_secs; keepalive_secs),
        field!("ssh.initial_command", "Command after login", text("none"), any, SshSettings, EffectiveSsh, initial_command; initial_command),
    ]
}

fn vnc_fields() -> Fields<VncSettings, EffectiveVnc> {
    vec![
        field!("vnc.quality", "Quality", choice_kind(quality_options()), any, VncSettings, EffectiveVnc, quality; quality),
        field!("vnc.view_only", "View only", FieldKind::Toggle, any, VncSettings, EffectiveVnc, view_only; view_only),
        field!("vnc.clipboard", "Share clipboard", FieldKind::Toggle, any, VncSettings, EffectiveVnc, clipboard; clipboard),
        field!("vnc.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, VncSettings, EffectiveVnc, resize_to_window; resize_to_window),
        field!("vnc.scaling", "Scaling", choice_kind(scaling_options()), any, VncSettings, EffectiveVnc, scaling; scaling),
    ]
}

/// The console's display settings: VNC's, under the Proxmox endpoint's `console`.
fn proxmox_fields() -> Fields<ProxmoxSettings, EffectiveProxmox> {
    vec![
        field!("proxmox.quality", "Quality", choice_kind(quality_options()), any, ProxmoxSettings, EffectiveProxmox, console.quality; console.quality),
        field!("proxmox.view_only", "View only", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.view_only; console.view_only),
        field!("proxmox.clipboard", "Share clipboard", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.clipboard; console.clipboard),
        field!("proxmox.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.resize_to_window; console.resize_to_window),
        field!("proxmox.scaling", "Scaling", choice_kind(scaling_options()), any, ProxmoxSettings, EffectiveProxmox, console.scaling; console.scaling),
    ]
}

/// A GL.iNet / PiKVM's display settings: the two VNC's kvmd honours.
fn pikvm_fields() -> Fields<PiKvmSettings, EffectivePiKvm> {
    vec![
        field!("pikvm.view_only", "View only", FieldKind::Toggle, any, PiKvmSettings, EffectivePiKvm, view_only; view_only),
        field!("pikvm.scaling", "Scaling", choice_kind(scaling_options()), any, PiKvmSettings, EffectivePiKvm, scaling; scaling),
    ]
}

fn screen_sharing_fields() -> Fields<ScreenSharingSettings, EffectiveScreenSharing> {
    vec![
        field!("screen_sharing.auth_mode", "Sign in with", choice_kind(ard_options()), any, ScreenSharingSettings, EffectiveScreenSharing, auth_mode; auth_mode),
        field!("screen_sharing.quality", "Quality", choice_kind(quality_options()), any, ScreenSharingSettings, EffectiveScreenSharing, quality; quality),
        field!("screen_sharing.clipboard", "Share clipboard", FieldKind::Toggle, any, ScreenSharingSettings, EffectiveScreenSharing, clipboard; clipboard),
        field!("screen_sharing.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, ScreenSharingSettings, EffectiveScreenSharing, resize_to_window; resize_to_window),
        field!("screen_sharing.scaling", "Scaling", choice_kind(scaling_options()), any, ScreenSharingSettings, EffectiveScreenSharing, scaling; scaling),
    ]
}

fn protocol_fields(
    own: &ProtocolSettings,
    eff: &EffectiveSettings,
    tree: &Tree,
) -> Vec<FieldModel> {
    fn models<S, E>(fields: Fields<S, E>, s: &S, e: &E, tree: &Tree) -> Vec<FieldModel> {
        fields.iter().map(|f| f.model(s, e, tree)).collect()
    }
    match (own, eff) {
        (ProtocolSettings::Rdp(s), EffectiveSettings::Rdp(e)) => models(rdp_fields(), s, e, tree),
        (ProtocolSettings::Ssh(s), EffectiveSettings::Ssh(e)) => models(ssh_fields(), s, e, tree),
        (ProtocolSettings::Vnc(s), EffectiveSettings::Vnc(e)) => models(vnc_fields(), s, e, tree),
        (ProtocolSettings::ScreenSharing(s), EffectiveSettings::ScreenSharing(e)) => {
            models(screen_sharing_fields(), s, e, tree)
        }
        (ProtocolSettings::Proxmox(s), EffectiveSettings::Proxmox(e)) => {
            models(proxmox_fields(), s, e, tree)
        }
        (ProtocolSettings::PiKvm(s), EffectiveSettings::PiKvm(e)) => {
            models(pikvm_fields(), s, e, tree)
        }
        _ => Vec::new(),
    }
}

fn set_protocol_field(
    own: &mut ProtocolSettings,
    key: &str,
    input: &FieldInput,
) -> Result<(), HaloError> {
    fn set_in<S, E>(
        fields: Fields<S, E>,
        s: &mut S,
        key: &str,
        input: &FieldInput,
    ) -> Result<(), HaloError> {
        fields
            .iter()
            .find(|f| f.key() == key)
            .ok_or_else(|| HaloError::invalid("That setting doesn't apply here."))?
            .set(s, input)
    }
    match own {
        ProtocolSettings::Rdp(s) => set_in(rdp_fields(), s, key, input),
        ProtocolSettings::Ssh(s) => set_in(ssh_fields(), s, key, input),
        ProtocolSettings::Vnc(s) => set_in(vnc_fields(), s, key, input),
        ProtocolSettings::ScreenSharing(s) => set_in(screen_sharing_fields(), s, key, input),
        ProtocolSettings::Proxmox(s) => set_in(proxmox_fields(), s, key, input),
        ProtocolSettings::PiKvm(s) => set_in(pikvm_fields(), s, key, input),
    }
}

fn protocol_title(p: Protocol) -> &'static str {
    match p {
        Protocol::Rdp => "Remote Desktop (RDP)",
        Protocol::Ssh => "SSH",
        Protocol::Vnc => "VNC",
        Protocol::ScreenSharing => "Screen Sharing",
        Protocol::Proxmox => "Proxmox Console",
        Protocol::PiKvm => "GL.iNet / PiKVM",
    }
}

fn folder_settings(d: &Defaults, p: Protocol) -> ProtocolSettings {
    match p {
        Protocol::Rdp => ProtocolSettings::Rdp(d.rdp.settings.clone()),
        Protocol::Ssh => ProtocolSettings::Ssh(d.ssh.settings.clone()),
        Protocol::Vnc => ProtocolSettings::Vnc(d.vnc.settings.clone()),
        Protocol::ScreenSharing => {
            ProtocolSettings::ScreenSharing(d.screen_sharing.settings.clone())
        }
        // A folder hands down the console settings, never a guest.
        Protocol::Proxmox => ProtocolSettings::Proxmox(ProxmoxSettings {
            guest: None,
            console: d.proxmox.settings.clone(),
        }),
        Protocol::PiKvm => ProtocolSettings::PiKvm(d.pikvm.settings.clone()),
    }
}

fn store_folder_settings(d: &mut Defaults, s: ProtocolSettings) {
    match s {
        ProtocolSettings::Rdp(s) => d.rdp.settings = s,
        ProtocolSettings::Ssh(s) => d.ssh.settings = s,
        ProtocolSettings::Vnc(s) => d.vnc.settings = s,
        ProtocolSettings::ScreenSharing(s) => d.screen_sharing.settings = s,
        ProtocolSettings::Proxmox(s) => d.proxmox.settings = s.console,
        ProtocolSettings::PiKvm(s) => d.pikvm.settings = s,
    }
}

fn folder_port_mut(d: &mut Defaults, p: Protocol) -> &mut Inheritable<u16> {
    match p {
        Protocol::Rdp => &mut d.rdp.port,
        Protocol::Ssh => &mut d.ssh.port,
        Protocol::Vnc => &mut d.vnc.port,
        Protocol::ScreenSharing => &mut d.screen_sharing.port,
        Protocol::Proxmox => &mut d.proxmox.port,
        Protocol::PiKvm => &mut d.pikvm.port,
    }
}

fn folder_credential_mut(d: &mut Defaults, p: Protocol) -> &mut CredRef {
    match p {
        Protocol::Rdp => &mut d.rdp.credential,
        Protocol::Ssh => &mut d.ssh.credential,
        Protocol::Vnc => &mut d.vnc.credential,
        Protocol::ScreenSharing => &mut d.screen_sharing.credential,
        Protocol::Proxmox => &mut d.proxmox.credential,
        Protocol::PiKvm => &mut d.pikvm.credential,
    }
}

// ---------- model building ----------

fn plain(key: &str, label: &str, kind: FieldKind, value: FieldValue) -> FieldModel {
    FieldModel {
        key: key.into(),
        label: label.into(),
        kind,
        value,
        origin: OriginModel::Own,
        inheritable: false,
        overridden: false,
    }
}

fn general_section(node: &Node) -> InspectorSection {
    let mut fields = vec![plain(
        "name",
        "Name",
        text("Name"),
        FieldValue::Text {
            value: node.name.clone(),
        },
    )];
    if let Some(h) = node.as_host() {
        fields.push(plain(
            "address",
            "Address",
            text("host name or IP"),
            FieldValue::Text {
                value: h.address.clone(),
            },
        ));
    }
    fields.extend([
        plain(
            "notes",
            "Notes",
            FieldKind::Text {
                multiline: true,
                placeholder: String::new(),
            },
            FieldValue::Text {
                value: node.notes.clone(),
            },
        ),
        plain(
            "tags",
            "Tags",
            FieldKind::Tags,
            FieldValue::Tags {
                values: node.tags.clone(),
            },
        ),
        plain(
            "icon",
            "Icon",
            text("SF Symbol name"),
            FieldValue::Text {
                value: node.icon.clone().unwrap_or_default(),
            },
        ),
        plain(
            "color",
            "Color",
            text("#RRGGBB"),
            FieldValue::Text {
                value: node.color.clone().unwrap_or_default(),
            },
        ),
    ]);
    InspectorSection {
        id: "general".into(),
        title: "General".into(),
        fields,
    }
}

fn credential_field(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    own: CredRef,
    resolved: Resolved<CredRef>,
) -> FieldModel {
    let name = match resolved.value {
        CredRef::Saved(id) => credentials.get(&id).map(|c| c.name.clone()),
        _ => None,
    };
    FieldModel {
        key: "credential".into(),
        label: "Credential".into(),
        kind: FieldKind::Credential,
        value: FieldValue::Credential {
            choice: cred_choice(resolved.value),
            name,
        },
        origin: origin_model(tree, resolved.origin),
        inheritable: true,
        overridden: own != CredRef::Inherit,
    }
}

fn port_field(tree: &Tree, own: &Inheritable<u16>, resolved: Resolved<u16>) -> FieldModel {
    FieldModel {
        key: "port".into(),
        label: "Port".into(),
        kind: FieldKind::Integer { min: 1, max: 65535 },
        value: resolved.value.to_value(),
        origin: origin_model(tree, resolved.origin),
        inheritable: true,
        overridden: matches!(own, Inheritable::Value(_)),
    }
}

fn credential_section(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    own: CredRef,
    resolved: Resolved<CredRef>,
) -> InspectorSection {
    InspectorSection {
        id: "credential".into(),
        title: "Credential".into(),
        fields: vec![credential_field(tree, credentials, own, resolved)],
    }
}

/// A port edit: `Inherit` clears the override, `Set` needs an integer in 1..=65535.
fn port_input(input: &FieldInput) -> Result<Inheritable<u16>, HaloError> {
    Ok(match input {
        FieldInput::Inherit => Inheritable::Inherit,
        FieldInput::Set { value } => Inheritable::Value(
            u16::from_value(value)
                .filter(|p| *p > 0)
                .ok_or_else(bad_value)?,
        ),
    })
}

fn node_model(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    node: &Node,
) -> InspectorModel {
    let mut sections = vec![general_section(node)];
    let mut links = Vec::new();
    match &node.kind {
        NodeKind::Folder(f) => {
            let resolved =
                tree.resolve_generic_credential_under(node.parent_id, f.defaults.credential);
            sections.push(credential_section(
                tree,
                credentials,
                f.defaults.credential,
                resolved,
            ));
            for p in [
                Protocol::Rdp,
                Protocol::Ssh,
                Protocol::Vnc,
                Protocol::ScreenSharing,
                Protocol::Proxmox,
                Protocol::PiKvm,
            ] {
                links.push(InspectorLink {
                    title: format!("{} defaults", protocol_title(p)),
                    target: Target::FolderProtocol {
                        id: node.id.to_string(),
                        protocol: p.into(),
                    },
                });
            }
        }
        NodeKind::Host(h) => {
            let resolved = tree.resolve_generic_credential_under(node.parent_id, h.credential);
            sections.push(credential_section(
                tree,
                credentials,
                h.credential,
                resolved,
            ));
            for ep in h.endpoints.values() {
                let default = if h.default_endpoint == Some(ep.id) {
                    " (default)"
                } else {
                    ""
                };
                links.push(InspectorLink {
                    title: format!(
                        "{}{}",
                        ep.label
                            .clone()
                            .unwrap_or_else(|| protocol_title(ep.protocol()).into()),
                        default
                    ),
                    target: Target::Endpoint {
                        host: node.id.to_string(),
                        endpoint: ep.id.to_string(),
                    },
                });
            }
        }
    }
    InspectorModel {
        title: node.name.clone(),
        sections,
        links,
    }
}

fn endpoint_model(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    host_id: Uuid,
    endpoint_id: Uuid,
) -> Result<InspectorModel, HaloError> {
    let node = tree.get(host_id).ok_or_else(HaloError::not_found)?;
    let host = node.as_host().ok_or_else(HaloError::not_found)?;
    let ep = host
        .endpoints
        .get(&endpoint_id)
        .ok_or_else(HaloError::not_found)?;
    let eff = tree
        .resolve(host_id, endpoint_id)
        .map_err(|_| HaloError::not_found())?;
    let connection = vec![
        plain(
            "label",
            "Label",
            text(protocol_title(ep.protocol())),
            FieldValue::Text {
                value: ep.label.clone().unwrap_or_default(),
            },
        ),
        port_field(tree, &ep.port, eff.port.clone()),
        plain(
            "address_override",
            "Address override",
            text(&host.address),
            FieldValue::Text {
                value: ep.address_override.clone().unwrap_or_default(),
            },
        ),
        credential_field(tree, credentials, ep.credential, eff.credential.clone()),
    ];
    Ok(InspectorModel {
        title: format!("{} · {}", node.name, protocol_title(ep.protocol())),
        sections: vec![
            InspectorSection {
                id: "connection".into(),
                title: "Connection".into(),
                fields: connection,
            },
            InspectorSection {
                id: "protocol".into(),
                title: protocol_title(ep.protocol()).into(),
                fields: protocol_fields(&ep.settings, &eff.settings, tree),
            },
        ],
        links: Vec::new(),
    })
}

fn folder_protocol_model(
    tree: &Tree,
    credentials: &BTreeMap<Uuid, Credential>,
    folder_id: Uuid,
    p: Protocol,
) -> Result<InspectorModel, HaloError> {
    let node = tree.get(folder_id).ok_or_else(HaloError::not_found)?;
    let folder = node
        .as_folder()
        .ok_or_else(|| HaloError::invalid("Only folders have defaults."))?;
    let d = &folder.defaults;
    let own_settings = folder_settings(d, p);
    let eff = tree.resolve_settings_under(node.parent_id, &own_settings);
    let own_cred = d.credential_for(p);
    let fields = vec![
        port_field(
            tree,
            d.port_for(p),
            tree.resolve_port_under(node.parent_id, d.port_for(p), p),
        ),
        credential_field(
            tree,
            credentials,
            own_cred,
            tree.resolve_protocol_credential_under(folder_id, p),
        ),
    ];
    Ok(InspectorModel {
        title: format!("{} · {} defaults", node.name, protocol_title(p)),
        sections: vec![
            InspectorSection {
                id: "connection".into(),
                title: "Connection".into(),
                fields,
            },
            InspectorSection {
                id: "protocol".into(),
                title: protocol_title(p).into(),
                fields: protocol_fields(&own_settings, &eff, tree),
            },
        ],
        links: Vec::new(),
    })
}

fn optional_text(value: &FieldValue) -> Result<Option<String>, HaloError> {
    let s = String::from_value(value).ok_or_else(bad_value)?;
    Ok(if s.is_empty() { None } else { Some(s) })
}

fn set_node_field(node: &mut Node, key: &str, input: &FieldInput) -> Result<(), HaloError> {
    let FieldInput::Set { value } = input else {
        return Err(HaloError::invalid("That field can't inherit."));
    };
    match key {
        "name" => {
            let s = String::from_value(value).ok_or_else(bad_value)?;
            if s.is_empty() {
                return Err(HaloError::invalid("Enter a name."));
            }
            node.name = s;
        }
        "address" => {
            let s = String::from_value(value).ok_or_else(bad_value)?;
            let h = node
                .as_host_mut()
                .ok_or_else(|| HaloError::invalid("Only computers have an address."))?;
            if s.is_empty() {
                return Err(HaloError::invalid("Enter an address."));
            }
            h.address = s;
        }
        "notes" => node.notes = String::from_value(value).ok_or_else(bad_value)?,
        "icon" => node.icon = optional_text(value)?,
        "color" => node.color = optional_text(value)?,
        "tags" => {
            let FieldValue::Tags { values } = value else {
                return Err(bad_value());
            };
            node.tags = values
                .iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect();
        }
        _ => return Err(HaloError::invalid("That setting doesn't apply here.")),
    }
    Ok(())
}

fn target_node(target: &Target) -> Result<Uuid, HaloError> {
    match target {
        Target::Node { id } | Target::FolderProtocol { id, .. } => parse_id(id),
        Target::Endpoint { host, .. } => parse_id(host),
    }
}

#[uniffi::export]
impl HaloCore {
    pub fn inspector(&self, target: Target) -> Result<InspectorModel, HaloError> {
        self.read(|tree, credentials| match &target {
            Target::Node { id } => {
                let node = tree.get(parse_id(id)?).ok_or_else(HaloError::not_found)?;
                Ok(node_model(tree, credentials, node))
            }
            Target::Endpoint { host, endpoint } => {
                endpoint_model(tree, credentials, parse_id(host)?, parse_id(endpoint)?)
            }
            Target::FolderProtocol { id, protocol } => {
                folder_protocol_model(tree, credentials, parse_id(id)?, (*protocol).into())
            }
        })
    }

    pub fn set_field(
        &self,
        target: Target,
        key: String,
        value: FieldInput,
    ) -> Result<(), HaloError> {
        let node_id = target_node(&target)?;
        let structure = matches!(key.as_str(), "name" | "address" | "icon" | "color");
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, node_id, now, |node| match &target {
                Target::Node { .. } => set_node_field(node, &key, &value),
                Target::Endpoint { endpoint, .. } => {
                    let endpoint = parse_id(endpoint)?;
                    let h = node.as_host_mut().ok_or_else(HaloError::not_found)?;
                    let ep = h
                        .endpoints
                        .get_mut(&endpoint)
                        .ok_or_else(HaloError::not_found)?;
                    match key.as_str() {
                        "port" => {
                            ep.port = port_input(&value)?;
                            Ok(())
                        }
                        "label" | "address_override" => {
                            let v = match &value {
                                FieldInput::Inherit => None,
                                FieldInput::Set { value } => optional_text(value)?,
                            };
                            if key == "label" {
                                ep.label = v;
                            } else {
                                ep.address_override = v;
                            }
                            Ok(())
                        }
                        _ => set_protocol_field(&mut ep.settings, &key, &value),
                    }
                }
                Target::FolderProtocol { protocol, .. } => {
                    let p: Protocol = (*protocol).into();
                    let f = node
                        .as_folder_mut()
                        .ok_or_else(|| HaloError::invalid("Only folders have defaults."))?;
                    if key == "port" {
                        *folder_port_mut(&mut f.defaults, p) = port_input(&value)?;
                        return Ok(());
                    }
                    let mut settings = folder_settings(&f.defaults, p);
                    set_protocol_field(&mut settings, &key, &value)?;
                    store_folder_settings(&mut f.defaults, settings);
                    Ok(())
                }
            })?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![node_id.to_string()],
                    structure,
                    ..ChangeSet::default()
                },
            ))
        })
    }

    /// The guest a Proxmox endpoint opens, or `None` until one is chosen.
    /// Per endpoint: a guest is never inherited from a folder.
    pub fn proxmox_guest(
        &self,
        host: String,
        endpoint: String,
    ) -> Result<Option<ProxmoxGuestRecord>, HaloError> {
        let (host, endpoint) = (parse_id(&host)?, parse_id(&endpoint)?);
        self.read(|tree, _| {
            let ep = tree
                .get(host)
                .and_then(Node::as_host)
                .and_then(|h| h.endpoints.get(&endpoint))
                .ok_or_else(HaloError::not_found)?;
            match &ep.settings {
                ProtocolSettings::Proxmox(s) => Ok(s.guest.as_ref().map(Into::into)),
                _ => Err(HaloError::invalid("This isn't a Proxmox connection.")),
            }
        })
    }

    /// Chooses (or with `None` clears) the guest of a Proxmox endpoint.
    pub fn set_proxmox_guest(
        &self,
        host: String,
        endpoint: String,
        guest: Option<ProxmoxGuestRecord>,
    ) -> Result<(), HaloError> {
        let (host_id, endpoint) = (parse_id(&host)?, parse_id(&endpoint)?);
        let guest = guest
            .map(|g| {
                let node = g.node.trim().to_owned();
                if node.is_empty() || g.vmid == 0 {
                    return Err(HaloError::invalid("Choose a guest."));
                }
                Ok(ProxmoxGuest {
                    node,
                    vmid: g.vmid,
                    kind: g.kind.into(),
                    name: g
                        .name
                        .map(|n| n.trim().to_owned())
                        .filter(|n| !n.is_empty()),
                })
            })
            .transpose()?;
        self.write(move |repo, tree, _, now| {
            update_node(repo, tree, host_id, now, |node| {
                let ep = node
                    .as_host_mut()
                    .and_then(|h| h.endpoints.get_mut(&endpoint))
                    .ok_or_else(HaloError::not_found)?;
                match &mut ep.settings {
                    ProtocolSettings::Proxmox(s) => {
                        s.guest = guest;
                        Ok(())
                    }
                    _ => Err(HaloError::invalid("This isn't a Proxmox connection.")),
                }
            })?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![host_id.to_string()],
                    ..ChangeSet::default()
                },
            ))
        })
    }

    pub fn set_credential(&self, target: Target, choice: CredChoice) -> Result<(), HaloError> {
        let node_id = target_node(&target)?;
        self.write(move |repo, tree, credentials, now| {
            let new = cred_ref(&choice, credentials)?;
            update_node(repo, tree, node_id, now, |node| {
                match (&target, &mut node.kind) {
                    (Target::Node { .. }, NodeKind::Folder(f)) => f.defaults.credential = new,
                    (Target::Node { .. }, NodeKind::Host(h)) => h.credential = new,
                    (Target::Endpoint { endpoint, .. }, NodeKind::Host(h)) => {
                        let endpoint = parse_id(endpoint)?;
                        h.endpoints
                            .get_mut(&endpoint)
                            .ok_or_else(HaloError::not_found)?
                            .credential = new;
                    }
                    (Target::FolderProtocol { protocol, .. }, NodeKind::Folder(f)) => {
                        *folder_credential_mut(&mut f.defaults, (*protocol).into()) = new;
                    }
                    _ => return Err(HaloError::invalid("That target doesn't take a credential.")),
                }
                Ok(())
            })?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![node_id.to_string()],
                    credentials: true,
                    ..ChangeSet::default()
                },
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::tree::Position;
    use crate::ErrorKind;

    fn field<'a>(m: &'a InspectorModel, key: &str) -> &'a FieldModel {
        m.sections
            .iter()
            .flat_map(|s| s.fields.iter())
            .find(|f| f.key == key)
            .unwrap_or_else(|| panic!("no field {key}"))
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    struct Fx {
        _dir: tempfile::TempDir,
        c: std::sync::Arc<HaloCore>,
        folder: String,
        host: String,
        ssh: String,
    }

    fn fx() -> Fx {
        let (dir, c) = unlocked_test_core();
        let folder = c.create_folder(None, "Prod".into(), Position::End).unwrap();
        let host = c
            .create_host(
                Some(folder.clone()),
                "db01".into(),
                "10.99.4.21".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        let ssh = c.children(Some(folder.clone())).unwrap()[0].endpoints[0]
            .id
            .clone();
        Fx {
            _dir: dir,
            c,
            folder,
            host,
            ssh,
        }
    }

    #[test]
    fn port_inherits_from_folder_protocol_defaults() {
        let f = fx();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: f.ssh.clone(),
        };
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 22 });
        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);

        let fp = Target::FolderProtocol {
            id: f.folder.clone(),
            protocol: ProtocolTag::Ssh,
        };
        f.c.set_field(
            fp,
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer { value: 2222 },
            },
        )
        .unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 2222 });
        assert_eq!(
            field(&m, "port").origin,
            OriginModel::Folder {
                id: f.folder.clone(),
                name: "Prod".into()
            }
        );
        assert!(!field(&m, "port").overridden);

        f.c.set_field(
            ep.clone(),
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer { value: 2200 },
            },
        )
        .unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "port").origin, OriginModel::Own);
        assert!(field(&m, "port").overridden);

        f.c.set_field(ep.clone(), "port".into(), FieldInput::Inherit)
            .unwrap();
        assert_eq!(
            field(&f.c.inspector(ep).unwrap(), "port").value,
            FieldValue::Integer { value: 2222 }
        );
    }

    #[test]
    fn the_terminal_theme_is_a_choice() {
        let f = fx();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: f.ssh.clone(),
        };
        let m = f.c.inspector(ep.clone()).unwrap();
        let theme = field(&m, "ssh.theme");
        let FieldKind::Choice { options } = &theme.kind else {
            panic!("theme should be a choice");
        };
        let ids: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "dark",
                "default",
                "solarized-dark",
                "solarized-light",
                "dracula"
            ]
        );
        assert_eq!(theme.value, FieldValue::Choice { id: "dark".into() });
        let set = |id: &str| {
            f.c.set_field(
                ep.clone(),
                "ssh.theme".into(),
                FieldInput::Set {
                    value: FieldValue::Choice { id: id.into() },
                },
            )
        };
        set("dracula").unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        let theme = field(&m, "ssh.theme");
        assert_eq!(
            theme.value,
            FieldValue::Choice {
                id: "dracula".into()
            }
        );
        assert!(theme.overridden);
        assert_eq!(kind(set("neon")), ErrorKind::Invalid);
    }

    #[test]
    fn protocol_settings_show_and_set_with_validation() {
        let f = fx();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: f.ssh.clone(),
        };
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(
            field(&m, "ssh.font_size").value,
            FieldValue::Integer { value: 13 }
        );
        assert_eq!(field(&m, "ssh.font_size").origin, OriginModel::BuiltIn);
        f.c.set_field(
            ep.clone(),
            "ssh.font_size".into(),
            FieldInput::Set {
                value: FieldValue::Integer { value: 16 },
            },
        )
        .unwrap();
        assert_eq!(
            field(&f.c.inspector(ep.clone()).unwrap(), "ssh.font_size").value,
            FieldValue::Integer { value: 16 }
        );
        assert_eq!(
            kind(f.c.set_field(
                ep.clone(),
                "ssh.font_size".into(),
                FieldInput::Set {
                    value: FieldValue::Integer { value: 900 }
                }
            )),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(f.c.set_field(
                ep.clone(),
                "rdp.nla".into(),
                FieldInput::Set {
                    value: FieldValue::Bool { value: false }
                }
            )),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(f.c.set_field(ep, "bogus".into(), FieldInput::Inherit)),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn rdp_resolution_and_choices_roundtrip() {
        let f = fx();
        let rdp = f.c.add_endpoint(f.host.clone(), ProtocolTag::Rdp).unwrap();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: rdp,
        };
        let fixed = FieldValue::Resolution {
            mode: "fixed".into(),
            width: 1920,
            height: 1080,
        };
        f.c.set_field(
            ep.clone(),
            "rdp.resolution".into(),
            FieldInput::Set {
                value: fixed.clone(),
            },
        )
        .unwrap();
        f.c.set_field(
            ep.clone(),
            "rdp.scaling".into(),
            FieldInput::Set {
                value: FieldValue::Choice {
                    id: "actual_size".into(),
                },
            },
        )
        .unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "rdp.resolution").value, fixed);
        assert_eq!(
            field(&m, "rdp.scaling").value,
            FieldValue::Choice {
                id: "actual_size".into()
            }
        );
        let FieldKind::Choice { options } = &field(&m, "rdp.scaling").kind else {
            panic!("not a choice")
        };
        assert_eq!(options.len(), 2);
        // The toolbar's Display Scaling menu uses the same words.
        let dpi = field(&m, "rdp.dpi_scale");
        assert_eq!(dpi.label, "Display scaling");
        let FieldKind::Choice { options } = &dpi.kind else {
            panic!("not a choice")
        };
        assert_eq!(options[0].label, "Auto");
        let tiny = FieldValue::Resolution {
            mode: "fixed".into(),
            width: 10,
            height: 10,
        };
        assert_eq!(
            kind(f.c.set_field(ep, "rdp.resolution".into(), FieldInput::Set { value: tiny })),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn rdp_phone_resolution_defaults_to_same_and_roundtrips() {
        let f = fx();
        let rdp = f.c.add_endpoint(f.host.clone(), ProtocolTag::Rdp).unwrap();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: rdp,
        };
        let m = f.c.inspector(ep.clone()).unwrap();
        let phone = field(&m, "rdp.phone_resolution");
        assert_eq!(phone.label, "Resolution on iPhone");
        assert_eq!(
            phone.kind,
            FieldKind::Resolution {
                same_as_resolution: true
            }
        );
        let same = FieldValue::Resolution {
            mode: "same_as_resolution".into(),
            width: 0,
            height: 0,
        };
        assert_eq!(phone.value, same);
        assert_eq!(
            field(&m, "rdp.resolution").kind,
            FieldKind::Resolution {
                same_as_resolution: false
            }
        );
        let hd = FieldValue::Resolution {
            mode: "fixed".into(),
            width: 1920,
            height: 1080,
        };
        f.c.set_field(
            ep.clone(),
            "rdp.phone_resolution".into(),
            FieldInput::Set { value: hd.clone() },
        )
        .unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "rdp.phone_resolution").value, hd);
        // Same as Resolution can be set here too, over a folder's size.
        f.c.set_field(
            ep.clone(),
            "rdp.phone_resolution".into(),
            FieldInput::Set {
                value: same.clone(),
            },
        )
        .unwrap();
        let m = f.c.inspector(ep.clone()).unwrap();
        assert_eq!(field(&m, "rdp.phone_resolution").value, same);
        assert!(field(&m, "rdp.phone_resolution").overridden);
        // The usual Resolution has no such choice.
        assert_eq!(
            kind(f.c.set_field(ep, "rdp.resolution".into(), FieldInput::Set { value: same })),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn credentials_inherit_and_override() {
        let f = fx();
        let cred =
            f.c.create_credential(crate::credentials::CredentialInput {
                name: "root-key".into(),
                username: "root".into(),
                domain: None,
                secret: crate::credentials::SecretInput::Password {
                    password: "pw".into(),
                },
            })
            .unwrap();
        f.c.set_credential(
            Target::Node {
                id: f.folder.clone(),
            },
            CredChoice::Saved { id: cred.clone() },
        )
        .unwrap();
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: f.ssh.clone(),
        };
        let c = field(&f.c.inspector(ep.clone()).unwrap(), "credential").clone();
        assert_eq!(
            c.value,
            FieldValue::Credential {
                choice: CredChoice::Saved { id: cred.clone() },
                name: Some("root-key".into())
            }
        );
        assert_eq!(
            c.origin,
            OriginModel::Folder {
                id: f.folder.clone(),
                name: "Prod".into()
            }
        );
        f.c.set_credential(Target::Node { id: f.host.clone() }, CredChoice::Prompt)
            .unwrap();
        let c = field(&f.c.inspector(ep).unwrap(), "credential").clone();
        assert_eq!(c.origin, OriginModel::Host);
        assert_eq!(
            kind(f.c.set_credential(
                Target::Node { id: f.host.clone() },
                CredChoice::Saved {
                    id: uuid::Uuid::new_v4().to_string()
                }
            )),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn folder_protocol_credential_falls_back_to_the_folders_own_generic() {
        let f = fx();
        let cred =
            f.c.create_credential(crate::credentials::CredentialInput {
                name: "k".into(),
                username: "root".into(),
                domain: None,
                secret: crate::credentials::SecretInput::Password {
                    password: "pw".into(),
                },
            })
            .unwrap();
        f.c.set_credential(
            Target::Node {
                id: f.folder.clone(),
            },
            CredChoice::Saved { id: cred.clone() },
        )
        .unwrap();
        let expected_value = FieldValue::Credential {
            choice: CredChoice::Saved { id: cred.clone() },
            name: Some("k".into()),
        };
        let expected_origin = OriginModel::Folder {
            id: f.folder.clone(),
            name: "Prod".into(),
        };
        let ep = Target::Endpoint {
            host: f.host.clone(),
            endpoint: f.ssh.clone(),
        };
        let c = field(&f.c.inspector(ep).unwrap(), "credential").clone();
        assert_eq!(c.value, expected_value);
        assert_eq!(c.origin, expected_origin);

        let fp = Target::FolderProtocol {
            id: f.folder.clone(),
            protocol: ProtocolTag::Ssh,
        };
        let c = field(&f.c.inspector(fp.clone()).unwrap(), "credential").clone();
        assert_eq!(c.value, expected_value, "same as the endpoint under it");
        assert_eq!(c.origin, expected_origin);
        assert!(!c.overridden);

        f.c.set_credential(fp.clone(), CredChoice::Prompt).unwrap();
        let c = field(&f.c.inspector(fp).unwrap(), "credential").clone();
        assert_eq!(c.origin, OriginModel::Own);
        assert!(c.overridden);
    }

    #[test]
    fn general_fields_and_links() {
        let f = fx();
        let node = Target::Node { id: f.host.clone() };
        f.c.set_field(
            node.clone(),
            "tags".into(),
            FieldInput::Set {
                value: FieldValue::Tags {
                    values: vec![" db ".into(), "".into()],
                },
            },
        )
        .unwrap();
        f.c.set_field(
            node.clone(),
            "notes".into(),
            FieldInput::Set {
                value: FieldValue::Text {
                    value: "primary".into(),
                },
            },
        )
        .unwrap();
        let m = f.c.inspector(node.clone()).unwrap();
        assert_eq!(
            field(&m, "tags").value,
            FieldValue::Tags {
                values: vec!["db".into()]
            }
        );
        assert_eq!(
            field(&m, "address").value,
            FieldValue::Text {
                value: "10.99.4.21".into()
            }
        );
        assert_eq!(m.links.len(), 1, "one link per connection");
        assert_eq!(
            kind(f.c.set_field(node.clone(), "name".into(), FieldInput::Inherit)),
            ErrorKind::Invalid
        );
        let folder =
            f.c.inspector(Target::Node {
                id: f.folder.clone(),
            })
            .unwrap();
        assert_eq!(folder.links.len(), 6, "one link per protocol's defaults");
    }

    fn proxmox_host(f: &Fx) -> (String, Target) {
        let host =
            f.c.create_host(
                Some(f.folder.clone()),
                "pve".into(),
                "10.0.0.5".into(),
                vec![ProtocolTag::Proxmox],
                Position::End,
            )
            .unwrap();
        let ep =
            f.c.children(Some(f.folder.clone()))
                .unwrap()
                .iter()
                .find(|r| r.id == host)
                .unwrap()
                .endpoints[0]
                .id
                .clone();
        let target = Target::Endpoint {
            host: host.clone(),
            endpoint: ep.clone(),
        };
        (ep, target)
    }

    #[test]
    fn a_proxmox_endpoint_shows_port_8006_and_console_settings() {
        let f = fx();
        let (_, target) = proxmox_host(&f);
        let m = f.c.inspector(target.clone()).unwrap();
        assert!(m.title.ends_with("Proxmox Console"));
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8006 });
        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);
        assert_eq!(
            field(&m, "proxmox.view_only").value,
            FieldValue::Bool { value: false }
        );
        assert!(m.sections.iter().any(|s| s.title == "Proxmox Console"));

        f.c.set_field(
            target.clone(),
            "proxmox.view_only".into(),
            FieldInput::Set {
                value: FieldValue::Bool { value: true },
            },
        )
        .unwrap();
        let m = f.c.inspector(target.clone()).unwrap();
        assert_eq!(
            field(&m, "proxmox.view_only").value,
            FieldValue::Bool { value: true }
        );
        assert!(field(&m, "proxmox.view_only").overridden);
        assert_eq!(
            kind(f.c.set_field(target, "vnc.view_only".into(), FieldInput::Inherit)),
            ErrorKind::Invalid,
            "VNC's keys don't apply to a Proxmox endpoint"
        );
    }

    #[test]
    fn folder_defaults_for_proxmox_hand_down_port_and_console_settings() {
        let f = fx();
        let (_, target) = proxmox_host(&f);
        let fp = Target::FolderProtocol {
            id: f.folder.clone(),
            protocol: ProtocolTag::Proxmox,
        };
        let m = f.c.inspector(fp.clone()).unwrap();
        assert!(m.title.ends_with("Proxmox Console defaults"));
        assert!(
            !m.sections
                .iter()
                .flat_map(|s| &s.fields)
                .any(|x| x.key.contains("guest")),
            "a guest is never a folder default"
        );
        f.c.set_field(
            fp.clone(),
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer { value: 8007 },
            },
        )
        .unwrap();
        f.c.set_field(
            fp,
            "proxmox.clipboard".into(),
            FieldInput::Set {
                value: FieldValue::Bool { value: false },
            },
        )
        .unwrap();
        let m = f.c.inspector(target).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8007 });
        assert_eq!(
            field(&m, "proxmox.clipboard").value,
            FieldValue::Bool { value: false }
        );
        assert!(!field(&m, "proxmox.clipboard").overridden);
    }

    fn pikvm_host(f: &Fx) -> Target {
        let host =
            f.c.create_host(
                Some(f.folder.clone()),
                "kvm".into(),
                "10.0.0.6".into(),
                vec![ProtocolTag::PiKvm],
                Position::End,
            )
            .unwrap();
        let ep =
            f.c.children(Some(f.folder.clone()))
                .unwrap()
                .iter()
                .find(|r| r.id == host)
                .unwrap()
                .endpoints[0]
                .id
                .clone();
        Target::Endpoint { host, endpoint: ep }
    }

    #[test]
    fn a_pikvm_endpoint_shows_port_443_and_its_two_settings() {
        let f = fx();
        let target = pikvm_host(&f);
        let m = f.c.inspector(target.clone()).unwrap();
        assert!(m.title.ends_with("GL.iNet / PiKVM"));
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 443 });
        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);
        let keys: Vec<&str> = m
            .sections
            .iter()
            .flat_map(|s| &s.fields)
            .map(|x| x.key.as_str())
            .filter(|k| k.starts_with("pikvm."))
            .collect();
        assert_eq!(keys, ["pikvm.view_only", "pikvm.scaling"]);
        assert_eq!(
            field(&m, "pikvm.view_only").value,
            FieldValue::Bool { value: false }
        );

        f.c.set_field(
            target.clone(),
            "pikvm.view_only".into(),
            FieldInput::Set {
                value: FieldValue::Bool { value: true },
            },
        )
        .unwrap();
        let m = f.c.inspector(target.clone()).unwrap();
        assert_eq!(
            field(&m, "pikvm.view_only").value,
            FieldValue::Bool { value: true }
        );
        assert!(field(&m, "pikvm.view_only").overridden);
        assert_eq!(
            kind(f.c.set_field(target, "vnc.view_only".into(), FieldInput::Inherit)),
            ErrorKind::Invalid,
            "VNC's keys don't apply to a PiKVM endpoint"
        );
    }

    #[test]
    fn folder_defaults_for_pikvm_hand_down_port_and_settings() {
        let f = fx();
        let target = pikvm_host(&f);
        let fp = Target::FolderProtocol {
            id: f.folder.clone(),
            protocol: ProtocolTag::PiKvm,
        };
        let m = f.c.inspector(fp.clone()).unwrap();
        assert!(m.title.ends_with("GL.iNet / PiKVM defaults"));
        f.c.set_field(
            fp.clone(),
            "port".into(),
            FieldInput::Set {
                value: FieldValue::Integer { value: 8443 },
            },
        )
        .unwrap();
        f.c.set_field(
            fp,
            "pikvm.view_only".into(),
            FieldInput::Set {
                value: FieldValue::Bool { value: true },
            },
        )
        .unwrap();
        let m = f.c.inspector(target).unwrap();
        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8443 });
        assert_eq!(
            field(&m, "pikvm.view_only").value,
            FieldValue::Bool { value: true }
        );
        assert!(!field(&m, "pikvm.view_only").overridden);
    }

    #[test]
    fn the_proxmox_guest_is_set_cleared_and_never_inherited() {
        let f = fx();
        let (ep, _) = proxmox_host(&f);
        let host = f.c.children(Some(f.folder.clone())).unwrap()[1].id.clone();
        assert_eq!(f.c.proxmox_guest(host.clone(), ep.clone()).unwrap(), None);

        let guest = ProxmoxGuestRecord {
            node: " pve1 ".into(),
            vmid: 104,
            kind: GuestKindRecord::Lxc,
            name: Some("web-01 (104)".into()),
        };
        f.c.set_proxmox_guest(host.clone(), ep.clone(), Some(guest))
            .unwrap();
        assert_eq!(
            f.c.proxmox_guest(host.clone(), ep.clone()).unwrap(),
            Some(ProxmoxGuestRecord {
                node: "pve1".into(),
                vmid: 104,
                kind: GuestKindRecord::Lxc,
                name: Some("web-01 (104)".into()),
            })
        );
        let bad = ProxmoxGuestRecord {
            node: "".into(),
            vmid: 104,
            kind: GuestKindRecord::Qemu,
            name: None,
        };
        assert_eq!(
            kind(f.c.set_proxmox_guest(host.clone(), ep.clone(), Some(bad))),
            ErrorKind::Invalid
        );
        // An SSH endpoint has no guest.
        assert_eq!(
            kind(f.c.proxmox_guest(host.clone(), f.ssh.clone())),
            ErrorKind::NotFound
        );
        f.c.set_proxmox_guest(host.clone(), ep.clone(), None)
            .unwrap();
        assert_eq!(f.c.proxmox_guest(host, ep).unwrap(), None);
    }
}

//! Editing a folder, a computer or one of its connections. The core describes
//! what can be edited ([`InspectorModel`]): sections of typed fields, each with
//! where its value comes from. This pane draws them and writes changes back.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use halo_ffi::{
    CredChoice, CredKindTag, CredentialRow, FieldInput, FieldKind, FieldModel, FieldValue,
    HaloCore, InspectorModel, OriginModel, ProtocolTag, Target,
};
use iced::widget::{button, column, container, pick_list, row};
use iced::{Element, Fill};

use crate::app::{protocol_name, PROTOCOLS};
use crate::ui::{self, Icon};

pub struct Inspector {
    pub vault: String,
    /// The folder or computer being edited.
    pub node: String,
    core: Arc<HaloCore>,
    target: Target,
    model: Option<InspectorModel>,
    /// Text being typed into a field, by key, until it's saved.
    drafts: HashMap<String, String>,
    credentials: Vec<CredentialRow>,
    error: Option<String>,
    /// A shared vault this member may only read (a Viewer): values show as
    /// text and nothing can be changed.
    read_only: bool,
}

#[derive(Debug, Clone)]
pub enum InspectorMessage {
    Draft(String, String),
    Save(String),
    Toggle(String, bool),
    Choice(String, String),
    Resolution(String, ResolutionMode),
    /// Clear this field's own value, so it's inherited again.
    Inherit(String),
    Credential(CredChoice),
    Open(Target),
    Back,
    AddConnection(ProtocolTag),
    RemoveConnection(String),
    MakeDefault(String),
    ChooseGuest,
}

/// What the app does after a message.
pub enum Outcome {
    Stay,
    /// Something shown outside the pane may have changed (a name, the tree).
    Changed,
    ChooseGuest {
        host: String,
        endpoint: String,
    },
}

/// RDP's resolution modes, as the core names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionMode {
    FitWindow,
    MatchDisplay,
    Fixed,
}

impl ResolutionMode {
    const ALL: [Self; 3] = [Self::FitWindow, Self::MatchDisplay, Self::Fixed];

    fn id(self) -> &'static str {
        match self {
            Self::FitWindow => "fit_window",
            Self::MatchDisplay => "match_display",
            Self::Fixed => "fixed",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "match_display" => Self::MatchDisplay,
            "fixed" => Self::Fixed,
            _ => Self::FitWindow,
        }
    }
}

impl fmt::Display for ResolutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::FitWindow => "Fit the window",
            Self::MatchDisplay => "Match the display",
            Self::Fixed => "Fixed size",
        })
    }
}

/// A pick list entry with an id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    id: String,
    label: String,
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

/// A credential pick list entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CredentialOption {
    choice: CredChoice,
    label: String,
}

impl fmt::Display for CredentialOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

/// A protocol to add, for the "Add connection" pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NewConnection(ProtocolTag);

impl fmt::Display for NewConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(protocol_name(self.0))
    }
}

fn origin(field: &FieldModel) -> Option<String> {
    if field.overridden {
        return None;
    }
    match &field.origin {
        OriginModel::Own => None,
        OriginModel::Host => Some("from the computer".into()),
        OriginModel::Folder { name, .. } => Some(format!("from {name}")),
        OriginModel::BuiltIn => Some("default".into()),
    }
}

/// A field's value as text, for a member who can't change it.
fn shown(field: &FieldModel) -> String {
    match (&field.value, &field.kind) {
        (FieldValue::Bool { value }, _) => if *value { "On" } else { "Off" }.into(),
        (FieldValue::Choice { id }, FieldKind::Choice { options }) => options
            .iter()
            .find(|o| &o.id == id)
            .map_or_else(|| id.clone(), |o| o.label.clone()),
        (FieldValue::Credential { name, .. }, _) => name.clone().unwrap_or_else(|| "None".into()),
        (
            FieldValue::Resolution {
                mode,
                width,
                height,
            },
            _,
        ) => match ResolutionMode::from_id(mode) {
            ResolutionMode::Fixed => format!("{width} × {height}"),
            m => m.to_string(),
        },
        (value, _) => value_text(value),
    }
}

fn value_text(value: &FieldValue) -> String {
    match value {
        FieldValue::Text { value } => value.clone(),
        FieldValue::Integer { value } => value.to_string(),
        FieldValue::Tags { values } => values.join(", "),
        _ => String::new(),
    }
}

impl Inspector {
    /// Edits `node` (a folder or computer) in `vault`.
    pub fn open(vault: String, node: String, core: Arc<HaloCore>) -> Self {
        let mut inspector = Self {
            vault,
            target: Target::Node { id: node.clone() },
            node,
            core,
            model: None,
            drafts: HashMap::new(),
            credentials: Vec::new(),
            error: None,
            read_only: false,
        };
        inspector.reload();
        inspector
    }

    /// Whether this member may only look (a shared vault's Viewer).
    #[cfg(test)]
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    fn reload(&mut self) {
        self.read_only = self.core.access().is_some_and(|a| !a.can_edit);
        match self.core.inspector(self.target.clone()) {
            Ok(model) => self.model = Some(model),
            Err(e) => self.error = Some(e.to_string()),
        }
        self.credentials = self.core.credentials().unwrap_or_default();
    }

    fn field(&self, key: &str) -> Option<&FieldModel> {
        self.model
            .as_ref()?
            .sections
            .iter()
            .flat_map(|s| &s.fields)
            .find(|f| f.key == key)
    }

    /// Writes one field and reloads; `Changed` on success.
    fn set(&mut self, key: &str, input: FieldInput) -> Outcome {
        match self
            .core
            .set_field(self.target.clone(), key.to_owned(), input)
        {
            Ok(()) => {
                self.error = None;
                self.drafts
                    .retain(|k, _| k != key && !k.starts_with(&format!("{key}.")));
                self.reload();
                Outcome::Changed
            }
            Err(e) => {
                self.error = Some(e.to_string());
                Outcome::Stay
            }
        }
    }

    /// The value typed into `key`, ready to save.
    fn typed(&self, field: &FieldModel) -> Result<FieldInput, String> {
        let key = &field.key;
        let draft = |k: &str| self.drafts.get(k).cloned();
        let set = |value| Ok(FieldInput::Set { value });
        match &field.kind {
            FieldKind::Text { .. } => set(FieldValue::Text {
                value: draft(key).unwrap_or_else(|| value_text(&field.value)),
            }),
            FieldKind::Integer { min, max } => {
                let typed = draft(key).unwrap_or_else(|| value_text(&field.value));
                if typed.trim().is_empty() && field.inheritable {
                    return Ok(FieldInput::Inherit);
                }
                match typed.trim().parse::<i64>() {
                    Ok(value) if (*min..=*max).contains(&value) => {
                        set(FieldValue::Integer { value })
                    }
                    _ => Err(format!("Enter a whole number from {min} to {max}.")),
                }
            }
            FieldKind::Tags => set(FieldValue::Tags {
                values: draft(key)
                    .unwrap_or_default()
                    .split(',')
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect(),
            }),
            FieldKind::Resolution { .. } => {
                let (cw, ch) = match &field.value {
                    FieldValue::Resolution { width, height, .. } => (*width, *height),
                    _ => (0, 0),
                };
                let size = |part: &str, current: u32| {
                    draft(&format!("{key}.{part}"))
                        .unwrap_or_else(|| current.to_string())
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| "Enter the width and height in pixels.".to_owned())
                };
                set(FieldValue::Resolution {
                    mode: "fixed".into(),
                    width: size("width", cw)?,
                    height: size("height", ch)?,
                })
            }
            _ => Err("This field can't be typed into.".into()),
        }
    }

    pub fn update(&mut self, message: InspectorMessage) -> Outcome {
        let viewing = matches!(message, InspectorMessage::Open(_) | InspectorMessage::Back);
        if self.read_only && !viewing {
            return Outcome::Stay;
        }
        match message {
            InspectorMessage::Draft(key, value) => {
                self.drafts.insert(key, value);
                Outcome::Stay
            }
            InspectorMessage::Save(key) => {
                let Some(field) = self.field(&key) else {
                    return Outcome::Stay;
                };
                // Enter on an untouched field isn't an edit. Resolution drafts
                // live under the width and height subkeys instead.
                if !matches!(field.kind, FieldKind::Resolution { .. })
                    && !self.drafts.contains_key(&key)
                {
                    return Outcome::Stay;
                }
                match self.typed(field) {
                    Ok(input) => self.set(&key, input),
                    Err(e) => {
                        self.error = Some(e);
                        Outcome::Stay
                    }
                }
            }
            InspectorMessage::Toggle(key, on) => self.set(
                &key,
                FieldInput::Set {
                    value: FieldValue::Bool { value: on },
                },
            ),
            InspectorMessage::Choice(key, id) => self.set(
                &key,
                FieldInput::Set {
                    value: FieldValue::Choice { id },
                },
            ),
            InspectorMessage::Resolution(key, mode) => {
                let (width, height) = match self.field(&key).map(|f| &f.value) {
                    Some(FieldValue::Resolution { width, height, .. }) if *width > 0 => {
                        (*width, *height)
                    }
                    _ => (1920, 1080),
                };
                self.set(
                    &key,
                    FieldInput::Set {
                        value: FieldValue::Resolution {
                            mode: mode.id().into(),
                            width,
                            height,
                        },
                    },
                )
            }
            InspectorMessage::Inherit(key) => self.set(&key, FieldInput::Inherit),
            InspectorMessage::Credential(choice) => {
                match self.core.set_credential(self.target.clone(), choice) {
                    Ok(()) => {
                        self.error = None;
                        self.reload();
                        Outcome::Changed
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        Outcome::Stay
                    }
                }
            }
            InspectorMessage::Open(target) => {
                self.target = target;
                self.drafts.clear();
                self.error = None;
                self.reload();
                Outcome::Stay
            }
            InspectorMessage::Back => {
                self.target = Target::Node {
                    id: self.node.clone(),
                };
                self.drafts.clear();
                self.error = None;
                self.reload();
                Outcome::Stay
            }
            InspectorMessage::AddConnection(protocol) => {
                self.endpoint_change(|core, host| core.add_endpoint(host, protocol).map(|_| ()))
            }
            InspectorMessage::RemoveConnection(endpoint) => {
                self.endpoint_change(|core, host| core.remove_endpoint(host, endpoint))
            }
            InspectorMessage::MakeDefault(endpoint) => {
                self.endpoint_change(|core, host| core.set_default_endpoint(host, endpoint))
            }
            InspectorMessage::ChooseGuest => match &self.target {
                Target::Endpoint { host, endpoint } => Outcome::ChooseGuest {
                    host: host.clone(),
                    endpoint: endpoint.clone(),
                },
                _ => Outcome::Stay,
            },
        }
    }

    fn endpoint_change(
        &mut self,
        change: impl FnOnce(&HaloCore, String) -> Result<(), halo_ffi::HaloError>,
    ) -> Outcome {
        match change(&self.core, self.node.clone()) {
            Ok(()) => {
                self.error = None;
                self.reload();
                Outcome::Changed
            }
            Err(e) => {
                self.error = Some(e.to_string());
                Outcome::Stay
            }
        }
    }

    fn credential_options(&self, field: &FieldModel) -> Vec<CredentialOption> {
        let mut options = Vec::new();
        if field.inheritable {
            options.push(CredentialOption {
                choice: CredChoice::Inherit,
                label: "Inherited".into(),
            });
        }
        options.push(CredentialOption {
            choice: CredChoice::Prompt,
            label: "Ask when connecting".into(),
        });
        options.push(CredentialOption {
            choice: CredChoice::NoCredential,
            label: "None".into(),
        });
        for c in &self.credentials {
            let kind = match c.kind {
                CredKindTag::Password => "password",
                CredKindTag::SshKey => "SSH key",
                CredKindTag::ApiToken => "API token",
            };
            let user = if c.username.is_empty() {
                String::new()
            } else {
                format!(", {}", c.username)
            };
            options.push(CredentialOption {
                choice: CredChoice::Saved { id: c.id.clone() },
                label: format!("{} ({kind}{user})", c.name),
            });
        }
        options
    }

    fn control<'a>(&'a self, field: &'a FieldModel) -> Element<'a, InspectorMessage> {
        let key = field.key.clone();
        match &field.kind {
            FieldKind::Text { placeholder, .. } => self.typed_row(field, placeholder),
            FieldKind::Integer { .. } => self.typed_row(field, ""),
            FieldKind::Tags => self.typed_row(field, "Comma-separated"),
            FieldKind::Toggle => {
                let on = matches!(field.value, FieldValue::Bool { value: true });
                ui::switch(on)
                    .on_toggle(move |v| InspectorMessage::Toggle(key.clone(), v))
                    .into()
            }
            FieldKind::Choice { options } => {
                let choices: Vec<Choice> = options
                    .iter()
                    .map(|o| Choice {
                        id: o.id.clone(),
                        label: o.label.clone(),
                    })
                    .collect();
                let selected = match &field.value {
                    FieldValue::Choice { id } => choices.iter().find(|c| &c.id == id).cloned(),
                    _ => None,
                };
                pick_list(choices, selected, move |c: Choice| {
                    InspectorMessage::Choice(key.clone(), c.id)
                })
                .text_size(ui::BODY)
                .style(ui::menu_style)
                .width(Fill)
                .into()
            }
            FieldKind::Resolution { .. } => {
                let (mode, width, height) = match &field.value {
                    FieldValue::Resolution {
                        mode,
                        width,
                        height,
                    } => (ResolutionMode::from_id(mode), *width, *height),
                    _ => (ResolutionMode::FitWindow, 0, 0),
                };
                let pick = pick_list(ResolutionMode::ALL, Some(mode), {
                    let key = key.clone();
                    move |m| InspectorMessage::Resolution(key.clone(), m)
                })
                .text_size(ui::BODY)
                .style(ui::menu_style);
                if mode != ResolutionMode::Fixed {
                    return pick.width(Fill).into();
                }
                let part = |name: &'static str, current: u32| {
                    let k = format!("{key}.{name}");
                    let value = self
                        .drafts
                        .get(&k)
                        .cloned()
                        .unwrap_or_else(|| current.to_string());
                    ui::field(name, &value)
                        .on_input(move |s| InspectorMessage::Draft(k.clone(), s))
                        .on_submit(InspectorMessage::Save(key.clone()))
                        .width(Fill)
                };
                let typed = self
                    .drafts
                    .keys()
                    .any(|k| k.starts_with(&format!("{key}.")));
                let mut sizes = row![part("width", width), ui::body("×"), part("height", height)]
                    .spacing(ui::SPACE_S)
                    .align_y(iced::Center);
                if typed {
                    sizes = sizes.push(save_button(key.clone()));
                }
                column![pick.width(Fill), sizes].spacing(ui::SPACE_S).into()
            }
            FieldKind::Credential => {
                let options = self.credential_options(field);
                let selected = match &field.value {
                    FieldValue::Credential { choice, .. } => {
                        options.iter().find(|o| &o.choice == choice).cloned()
                    }
                    _ => None,
                };
                pick_list(options, selected, |o: CredentialOption| {
                    InspectorMessage::Credential(o.choice)
                })
                .text_size(ui::BODY)
                .style(ui::menu_style)
                .width(Fill)
                .into()
            }
        }
    }

    /// A text box that saves on Enter, with a Save button while there's unsaved text.
    fn typed_row<'a>(
        &'a self,
        field: &'a FieldModel,
        placeholder: &str,
    ) -> Element<'a, InspectorMessage> {
        let key = field.key.clone();
        let current = self
            .drafts
            .get(&key)
            .cloned()
            .unwrap_or_else(|| value_text(&field.value));
        let mut line = row![ui::field(placeholder, &current)
            .on_input({
                let key = key.clone();
                move |s| InspectorMessage::Draft(key.clone(), s)
            })
            .on_submit(InspectorMessage::Save(key.clone()))
            .width(Fill)]
        .spacing(ui::SPACE_S)
        .align_y(iced::Center);
        if self.drafts.contains_key(&key) {
            line = line.push(save_button(key));
        }
        line.into()
    }

    fn field_row<'a>(&'a self, field: &'a FieldModel) -> Element<'a, InspectorMessage> {
        // Short controls sit on the label's line; text goes full width below it.
        let inline = matches!(
            field.kind,
            FieldKind::Toggle | FieldKind::Choice { .. } | FieldKind::Integer { .. }
        );
        let main: Element<'a, InspectorMessage> = if self.read_only {
            if inline {
                ui::form_row(field.label.as_str(), ui::body(shown(field)))
            } else {
                column![ui::caption(field.label.as_str()), ui::body(shown(field))]
                    .spacing(ui::SPACE_XS)
                    .into()
            }
        } else if inline {
            ui::form_row(field.label.as_str(), self.control(field))
        } else {
            column![ui::caption(field.label.as_str()), self.control(field)]
                .spacing(ui::SPACE_XS)
                .into()
        };
        let mut notes = column![].spacing(2);
        if let FieldValue::Credential {
            name: Some(name), ..
        } = &field.value
        {
            if !field.overridden {
                notes = notes.push(ui::caption(format!("Uses {name}")));
            }
        }
        let mut origin_line = row![].spacing(ui::SPACE_S).align_y(iced::Center);
        let mut has_origin = false;
        if let Some(from) = origin(field) {
            origin_line = origin_line.push(ui::caption(format!("↳ {from}")));
            has_origin = true;
        } else if field.overridden && field.inheritable {
            origin_line = origin_line.push(ui::caption("Set here"));
            has_origin = true;
        }
        if field.overridden && field.inheritable && !self.read_only {
            let reset = if matches!(field.kind, FieldKind::Credential) {
                InspectorMessage::Credential(CredChoice::Inherit)
            } else {
                InspectorMessage::Inherit(field.key.clone())
            };
            origin_line = origin_line.push(ui::link_button("Reset to inherited", Some(reset)));
            has_origin = true;
        }
        if has_origin {
            notes = notes.push(origin_line);
        }
        column![main, notes].spacing(ui::SPACE_XS).into()
    }

    pub fn view(&self) -> Element<'_, InspectorMessage> {
        let Some(model) = &self.model else {
            return ui::unavailable(
                Icon::FolderX,
                "This item no longer exists",
                self.error.as_deref(),
            );
        };
        let on_node = matches!(self.target, Target::Node { .. });
        let mut header = row![].spacing(ui::SPACE_S).align_y(iced::Center);
        if !on_node {
            header = header.push(ui::icon_button(
                Icon::ChevronLeft,
                Some(InspectorMessage::Back),
            ));
        }
        header = header.push(ui::headline(model.title.as_str()).size(ui::TITLE3));
        let mut body = column![header].spacing(ui::SPACE_M);
        if let Some(e) = &self.error {
            body = body.push(ui::error(e.as_str()));
        }
        if self.read_only {
            body = body.push(ui::footnote("You can view this vault but not change it."));
        }
        for section in &model.sections {
            let rows: Vec<Element<'_, InspectorMessage>> = section
                .fields
                .iter()
                .map(|field| self.field_row(field))
                .collect();
            body = body.push(ui::section(Some(section.title.as_str()), rows, None));
        }
        if let Target::Endpoint { host, endpoint } = &self.target {
            let proxmox = self
                .core
                .node(host.clone())
                .ok()
                .and_then(|n| n.endpoints.into_iter().find(|e| &e.id == endpoint))
                .is_some_and(|e| e.protocol == ProtocolTag::Proxmox);
            if proxmox {
                let guest = self
                    .core
                    .proxmox_guest(host.clone(), endpoint.clone())
                    .ok()
                    .flatten()
                    .map_or_else(
                        || "No guest chosen".to_owned(),
                        |g| crate::guests::label(&g),
                    );
                body = body.push(ui::section(
                    None,
                    vec![column![
                        ui::form_row(
                            "Guest",
                            ui::secondary_button(
                                "Choose Guest…",
                                (!self.read_only).then_some(InspectorMessage::ChooseGuest),
                            ),
                        ),
                        ui::caption(guest),
                    ]
                    .spacing(ui::SPACE_XS)
                    .into()],
                    None,
                ));
            }
        }
        if on_node {
            body = body.push(self.links_view(model));
        }
        ui::scroll(container(body).padding(16).width(Fill))
            .height(Fill)
            .into()
    }

    /// A computer's connections, or a folder's per-protocol defaults.
    fn links_view<'a>(&'a self, model: &'a InspectorModel) -> Element<'a, InspectorMessage> {
        let node = self.core.node(self.node.clone()).ok();
        let is_host = node
            .as_ref()
            .is_some_and(|n| n.kind == halo_ffi::NodeKindTag::Host)
            && model
                .links
                .iter()
                .all(|l| matches!(l.target, Target::Endpoint { .. }));
        let endpoints = node.map(|n| n.endpoints).unwrap_or_default();
        let title = if is_host {
            "Connections"
        } else {
            "Defaults for computers in this folder"
        };
        let mut rows: Vec<Element<'a, InspectorMessage>> = Vec::new();
        for link in &model.links {
            let Target::Endpoint { endpoint, .. } = &link.target else {
                // A folder's per-protocol defaults: a row that opens them.
                rows.push(
                    button(
                        row![
                            ui::body(link.title.as_str()).width(Fill),
                            ui::icon(Icon::ChevronRight, ui::BODY).style(ui::secondary_text),
                        ]
                        .align_y(iced::Center),
                    )
                    .width(Fill)
                    .padding([2, 0])
                    .style(ui::list_row(false))
                    .on_press(InspectorMessage::Open(link.target.clone()))
                    .into(),
                );
                continue;
            };
            let found = endpoints.iter().find(|e| &e.id == endpoint);
            let default = found.is_some_and(|e| e.is_default);
            let mut head = row![].spacing(ui::SPACE_S).align_y(iced::Center);
            if let Some(e) = found {
                head = head.push(ui::tinted_icon(crate::app::protocol_icon(e.protocol), 14.0));
            }
            head = head.push(ui::body(link.title.as_str()));
            if default {
                head = head.push(ui::pill("Default"));
            }
            let mut actions = row![ui::link_button(
                "Settings",
                Some(InspectorMessage::Open(link.target.clone())),
            )]
            .spacing(ui::SPACE_M)
            .align_y(iced::Center);
            if !self.read_only {
                if !default {
                    actions = actions.push(ui::link_button(
                        "Make Default",
                        Some(InspectorMessage::MakeDefault(endpoint.clone())),
                    ));
                }
                actions = actions.push(
                    button(ui::body("Remove").size(ui::CALLOUT))
                        .padding(0)
                        .style(ui::destructive)
                        .on_press(InspectorMessage::RemoveConnection(endpoint.clone())),
                );
            }
            rows.push(column![head, actions].spacing(ui::SPACE_XS).into());
        }
        if is_host && !self.read_only {
            if model.links.is_empty() {
                rows.push(ui::footnote("No connections yet.").into());
            }
            let options: Vec<NewConnection> =
                PROTOCOLS.iter().copied().map(NewConnection).collect();
            rows.push(
                pick_list(options, None::<NewConnection>, |n| {
                    InspectorMessage::AddConnection(n.0)
                })
                .placeholder("Add Connection…")
                .text_size(ui::BODY)
                .style(ui::menu_style)
                .width(Fill)
                .into(),
            );
        }
        ui::section(Some(title), rows, None)
    }
}

/// The small prominent Save button beside a field with unsaved text.
fn save_button<'a>(key: String) -> Element<'a, InspectorMessage> {
    button(ui::body("Save").size(ui::CALLOUT))
        .padding([2, 8])
        .style(ui::prominent)
        .on_press(InspectorMessage::Save(key))
        .into()
}

#[cfg(test)]
mod tests {
    use halo_ffi::{CredentialInput, Position, SecretInput};

    use super::*;

    fn computer(dir: &tempfile::TempDir) -> (Arc<HaloCore>, String) {
        let registry =
            halo_ffi::VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let entry = registry.create_local("Test".into()).unwrap();
        let core = registry.core(entry.id).unwrap();
        core.create_vault("correct horse battery staple 42".into())
            .unwrap();
        let host = core
            .create_host(
                None,
                "nas".into(),
                "10.0.0.2".into(),
                vec![ProtocolTag::Ssh],
                Position::End,
            )
            .unwrap();
        (core, host)
    }

    fn value(i: &Inspector, key: &str) -> FieldValue {
        i.field(key).unwrap().value.clone()
    }

    #[test]
    fn typed_text_is_saved_on_enter_and_names_change_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let mut i = Inspector::open("v".into(), host.clone(), core.clone());
        let _ = i.update(InspectorMessage::Draft("name".into(), "storage".into()));
        assert_eq!(
            core.node(host.clone()).unwrap().name,
            "nas",
            "not saved while typing"
        );
        let outcome = i.update(InspectorMessage::Save("name".into()));
        assert!(matches!(outcome, Outcome::Changed));
        assert_eq!(core.node(host).unwrap().name, "storage");
        assert_eq!(
            value(&i, "name"),
            FieldValue::Text {
                value: "storage".into()
            }
        );
    }

    #[test]
    fn enter_preserves_untouched_tags_but_an_empty_draft_clears_them() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let mut i = Inspector::open("v".into(), host, core);
        let save = || InspectorMessage::Save("tags".into());
        let _ = i.update(InspectorMessage::Draft("tags".into(), "lab, nas".into()));
        assert!(matches!(i.update(save()), Outcome::Changed));
        assert!(matches!(i.update(save()), Outcome::Stay));
        i.reload();
        assert_eq!(
            value(&i, "tags"),
            FieldValue::Tags {
                values: vec!["lab".into(), "nas".into()]
            }
        );
        let _ = i.update(InspectorMessage::Draft("tags".into(), String::new()));
        assert!(matches!(i.update(save()), Outcome::Changed));
        assert_eq!(value(&i, "tags"), FieldValue::Tags { values: vec![] });
    }

    #[test]
    fn saves_dotted_keys_and_resolution_parts_on_their_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let ssh = core.node(host.clone()).unwrap().endpoints[0].id.clone();
        let rdp = core.add_endpoint(host.clone(), ProtocolTag::Rdp).unwrap();
        let mut i = Inspector::open("v".into(), host.clone(), core);
        let _ = i.update(InspectorMessage::Open(Target::Endpoint {
            host: host.clone(),
            endpoint: ssh,
        }));
        let _ = i.update(InspectorMessage::Draft("ssh.font_size".into(), "19".into()));
        let _ = i.update(InspectorMessage::Save("ssh.font_size".into()));
        assert_eq!(
            value(&i, "ssh.font_size"),
            FieldValue::Integer { value: 19 }
        );

        let _ = i.update(InspectorMessage::Open(Target::Endpoint {
            host,
            endpoint: rdp,
        }));
        let _ = i.update(InspectorMessage::Resolution(
            "rdp.resolution".into(),
            ResolutionMode::Fixed,
        ));
        let _ = i.update(InspectorMessage::Draft(
            "rdp.resolution.width".into(),
            "1600".into(),
        ));
        let _ = i.update(InspectorMessage::Draft(
            "rdp.resolution.height".into(),
            "900".into(),
        ));
        let _ = i.update(InspectorMessage::Save("rdp.resolution".into()));
        assert_eq!(
            value(&i, "rdp.resolution"),
            FieldValue::Resolution {
                mode: "fixed".into(),
                width: 1600,
                height: 900
            }
        );
        assert!(i.drafts.is_empty());
    }

    #[test]
    fn a_connection_port_is_validated_then_inherited_again() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let endpoint = core.node(host.clone()).unwrap().endpoints[0].id.clone();
        let mut i = Inspector::open("v".into(), host.clone(), core);
        let _ = i.update(InspectorMessage::Open(Target::Endpoint { host, endpoint }));
        let _ = i.update(InspectorMessage::Draft("port".into(), "99999".into()));
        let _ = i.update(InspectorMessage::Save("port".into()));
        assert!(i.error.as_deref().unwrap().contains("whole number"));
        let _ = i.update(InspectorMessage::Draft("port".into(), "2222".into()));
        let _ = i.update(InspectorMessage::Save("port".into()));
        assert_eq!(value(&i, "port"), FieldValue::Integer { value: 2222 });
        assert!(i.field("port").unwrap().overridden);
        let _ = i.update(InspectorMessage::Inherit("port".into()));
        assert_eq!(value(&i, "port"), FieldValue::Integer { value: 22 });
        assert!(!i.field("port").unwrap().overridden);
    }

    #[test]
    fn connections_are_added_made_default_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let mut i = Inspector::open("v".into(), host.clone(), core.clone());
        let _ = i.update(InspectorMessage::AddConnection(ProtocolTag::Rdp));
        let endpoints = core.node(host.clone()).unwrap().endpoints;
        assert_eq!(endpoints.len(), 2);
        let rdp = endpoints
            .iter()
            .find(|e| e.protocol == ProtocolTag::Rdp)
            .unwrap()
            .id
            .clone();
        let _ = i.update(InspectorMessage::MakeDefault(rdp.clone()));
        assert!(core
            .node(host.clone())
            .unwrap()
            .endpoints
            .iter()
            .any(|e| e.id == rdp && e.is_default));
        let _ = i.update(InspectorMessage::RemoveConnection(rdp));
        assert_eq!(core.node(host).unwrap().endpoints.len(), 1);
    }

    #[test]
    fn a_saved_credential_is_chosen_and_reset_to_inherit() {
        let dir = tempfile::tempdir().unwrap();
        let (core, host) = computer(&dir);
        let id = core
            .create_credential(CredentialInput {
                name: "admin".into(),
                username: "root".into(),
                domain: None,
                secret: SecretInput::Password {
                    password: "pw".into(),
                },
            })
            .unwrap();
        let mut i = Inspector::open("v".into(), host, core);
        let field = i.field("credential").unwrap().clone();
        let options = i.credential_options(&field);
        assert!(options.iter().any(|o| o.label == "admin (password, root)"));
        let _ = i.update(InspectorMessage::Credential(CredChoice::Saved {
            id: id.clone(),
        }));
        assert!(matches!(
            value(&i, "credential"),
            FieldValue::Credential { choice: CredChoice::Saved { id: ref chosen }, .. } if *chosen == id
        ));
        assert!(i.field("credential").unwrap().overridden);
        let _ = i.update(InspectorMessage::Credential(CredChoice::Inherit));
        // Inherited again: the field shows what it inherits, and isn't its own.
        assert!(!i.field("credential").unwrap().overridden);
    }
}

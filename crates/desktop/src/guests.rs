//! Choosing the guest a Proxmox VE connection opens. Listing guests never
//! prompts: a missing or rejected API token, or a certificate Halo doesn't
//! know, comes back as an error that this pane answers before listing again.

use std::sync::Arc;

use halo_ffi::{
    CredChoice, CredentialInput, GuestKindRecord, GuestPower, GuestSummaryRecord, HaloCore,
    ProxmoxGuestRecord, ProxmoxListError, SecretInput, ServerCertificate, Target,
};
use iced::widget::{button, column, row, scrollable, text, text_input};
use iced::{Element, Fill, Font, Task};
use zeroize::Zeroize;

enum State {
    Loading,
    /// The connection needs an API token (none yet, or the last was refused).
    Token {
        token_id: String,
        secret: String,
        rejected: bool,
        error: Option<String>,
    },
    /// Trust the server's certificate before listing?
    Certificate {
        certificate: ServerCertificate,
        old: Option<String>,
    },
    List(Vec<GuestSummaryRecord>),
    Failed(String),
}

impl Drop for State {
    fn drop(&mut self) {
        if let State::Token { secret, .. } = self {
            secret.zeroize();
        }
    }
}

pub struct GuestPicker {
    pub vault: String,
    pub host: String,
    host_name: String,
    endpoint: String,
    core: Arc<HaloCore>,
    state: State,
}

#[derive(Debug, Clone)]
pub enum GuestMessage {
    Listed(Result<Vec<GuestSummaryRecord>, ProxmoxListError>),
    TokenId(String),
    TokenSecret(String),
    SaveToken,
    Trust,
    Retry,
    Pick(usize),
    Cancel,
}

/// What the app does after a message.
pub enum Outcome {
    Stay,
    /// A guest was chosen and saved.
    Picked,
    Cancelled,
}

fn kind_name(kind: GuestKindRecord) -> &'static str {
    match kind {
        GuestKindRecord::Qemu => "VM",
        GuestKindRecord::Lxc => "Container",
    }
}

fn power_name(power: GuestPower) -> &'static str {
    match power {
        GuestPower::Running => "running",
        GuestPower::Stopped => "stopped",
        GuestPower::Paused => "paused",
        GuestPower::Unknown => "unknown",
    }
}

/// How a chosen guest reads in the computer's details.
pub fn label(guest: &ProxmoxGuestRecord) -> String {
    let kind = kind_name(guest.kind);
    match &guest.name {
        Some(name) => format!("{name} ({kind} {})", guest.vmid),
        None => format!("{kind} {} on {}", guest.vmid, guest.node),
    }
}

impl GuestPicker {
    pub fn open(
        vault: String,
        host: String,
        host_name: String,
        endpoint: String,
        core: Arc<HaloCore>,
    ) -> (Self, Task<GuestMessage>) {
        let picker = Self {
            vault,
            host,
            host_name,
            endpoint,
            core,
            state: State::Loading,
        };
        let task = picker.list();
        (picker, task)
    }

    fn list(&self) -> Task<GuestMessage> {
        let (core, endpoint) = (self.core.clone(), self.endpoint.clone());
        Task::perform(
            async move { core.list_proxmox_guests(endpoint).await },
            GuestMessage::Listed,
        )
    }

    fn reload(&mut self) -> Task<GuestMessage> {
        self.state = State::Loading;
        self.list()
    }

    pub fn update(&mut self, message: GuestMessage) -> (Task<GuestMessage>, Outcome) {
        let task = match message {
            GuestMessage::Listed(Ok(guests)) => {
                self.state = State::List(guests);
                Task::none()
            }
            GuestMessage::Listed(Err(e)) => {
                self.state = match e {
                    ProxmoxListError::NoGuestToken | ProxmoxListError::TokenRejected => {
                        State::Token {
                            token_id: String::new(),
                            secret: String::new(),
                            rejected: matches!(e, ProxmoxListError::TokenRejected),
                            error: None,
                        }
                    }
                    ProxmoxListError::Untrusted { certificate } => State::Certificate {
                        certificate,
                        old: None,
                    },
                    ProxmoxListError::CertificateChanged {
                        certificate,
                        old_sha256,
                        ..
                    } => State::Certificate {
                        certificate,
                        old: Some(old_sha256),
                    },
                    other => State::Failed(other.to_string()),
                };
                Task::none()
            }
            GuestMessage::TokenId(s) => {
                if let State::Token { token_id, .. } = &mut self.state {
                    *token_id = s;
                }
                Task::none()
            }
            GuestMessage::TokenSecret(s) => {
                if let State::Token { secret, .. } = &mut self.state {
                    *secret = s;
                }
                Task::none()
            }
            GuestMessage::SaveToken => {
                let State::Token {
                    token_id,
                    secret,
                    error,
                    ..
                } = &mut self.state
                else {
                    return (Task::none(), Outcome::Stay);
                };
                let saved = self
                    .core
                    .create_credential(CredentialInput {
                        name: format!("{} API token", self.host_name),
                        username: token_id.trim().to_owned(),
                        domain: None,
                        secret: SecretInput::ApiToken {
                            secret: secret.clone(),
                        },
                    })
                    .and_then(|id| {
                        self.core.set_credential(
                            Target::Endpoint {
                                host: self.host.clone(),
                                endpoint: self.endpoint.clone(),
                            },
                            CredChoice::Saved { id },
                        )
                    });
                match saved {
                    Ok(()) => self.reload(),
                    Err(e) => {
                        *error = Some(e.to_string());
                        Task::none()
                    }
                }
            }
            GuestMessage::Trust => {
                let State::Certificate { certificate, .. } = &self.state else {
                    return (Task::none(), Outcome::Stay);
                };
                let sha256 = certificate.sha256.clone();
                match self
                    .core
                    .trust_proxmox_certificate(self.endpoint.clone(), sha256)
                {
                    Ok(()) => self.reload(),
                    Err(e) => {
                        self.state = State::Failed(e.to_string());
                        Task::none()
                    }
                }
            }
            GuestMessage::Retry => self.reload(),
            GuestMessage::Pick(i) => {
                let State::List(guests) = &self.state else {
                    return (Task::none(), Outcome::Stay);
                };
                let Some(g) = guests.get(i) else {
                    return (Task::none(), Outcome::Stay);
                };
                let guest = ProxmoxGuestRecord {
                    node: g.node.clone(),
                    vmid: g.vmid,
                    kind: g.kind,
                    name: g.name.clone(),
                };
                return match self.core.set_proxmox_guest(
                    self.host.clone(),
                    self.endpoint.clone(),
                    Some(guest),
                ) {
                    Ok(()) => (Task::none(), Outcome::Picked),
                    Err(e) => {
                        self.state = State::Failed(e.to_string());
                        (Task::none(), Outcome::Stay)
                    }
                };
            }
            GuestMessage::Cancel => return (Task::none(), Outcome::Cancelled),
        };
        (task, Outcome::Stay)
    }

    pub fn view(&self) -> Element<'_, GuestMessage> {
        let title = text(format!("Choose a Guest on {}", self.host_name)).size(24);
        let cancel = button("Cancel")
            .style(button::secondary)
            .on_press(GuestMessage::Cancel);
        let body: Element<'_, GuestMessage> = match &self.state {
            State::Loading => text("Asking the server for its guests…").into(),
            State::Failed(message) => column![
                text(message.as_str()),
                row![cancel, button("Try Again").on_press(GuestMessage::Retry)].spacing(12),
            ]
            .spacing(12)
            .into(),
            State::Token {
                token_id,
                secret,
                rejected,
                error,
            } => {
                let mut c = column![text(if *rejected {
                    "The server refused that API token. Enter another."
                } else {
                    "Halo lists and opens guests with a Proxmox VE API token. Create one in \
                     Datacenter › Permissions › API Tokens, then enter it here. It's saved \
                     in this vault."
                })]
                .spacing(12);
                if let Some(e) = error {
                    c = c.push(text(e.as_str()));
                }
                let ready = !token_id.trim().is_empty() && !secret.is_empty();
                c.push(
                    text_input("Token ID (user@realm!name)", token_id)
                        .on_input(GuestMessage::TokenId),
                )
                .push(
                    text_input("Secret", secret)
                        .secure(true)
                        .on_input(GuestMessage::TokenSecret)
                        .on_submit_maybe(ready.then_some(GuestMessage::SaveToken)),
                )
                .push(
                    row![
                        cancel,
                        button("Save and Continue")
                            .on_press_maybe(ready.then_some(GuestMessage::SaveToken)),
                    ]
                    .spacing(12),
                )
                .into()
            }
            State::Certificate { certificate, old } => {
                let mono = Font::MONOSPACE;
                let mut c = column![text(match old {
                    None => format!(
                        "Halo doesn't know {}:{}'s certificate yet. Check its fingerprint \
                         before you trust it.",
                        certificate.host, certificate.port
                    ),
                    Some(_) => format!(
                        "{}:{}'s certificate changed. Certificates are renewed from time to \
                         time, but a change can also mean someone is intercepting the \
                         connection.",
                        certificate.host, certificate.port
                    ),
                })]
                .spacing(12);
                if let Some(old) = old {
                    c = c.push(
                        text(format!(
                            "Previous SHA-256:\n{}",
                            crate::tabs::fingerprint_lines(old)
                        ))
                        .font(mono)
                        .size(13),
                    );
                }
                c.push(text(format!("Subject: {}", certificate.subject)).size(13))
                    .push(text(format!("Issuer: {}", certificate.issuer)).size(13))
                    .push(
                        text(format!(
                            "SHA-256:\n{}",
                            crate::tabs::fingerprint_lines(&certificate.sha256)
                        ))
                        .font(mono)
                        .size(13),
                    )
                    .push(row![cancel, button("Trust").on_press(GuestMessage::Trust)].spacing(12))
                    .into()
            }
            State::List(guests) => {
                let mut list = column![].spacing(4);
                for (i, g) in guests.iter().enumerate() {
                    let name = g.name.clone().unwrap_or_else(|| format!("{}", g.vmid));
                    list = list.push(
                        button(
                            row![
                                text(name).width(Fill),
                                text(format!(
                                    "{} {} · {} · {}",
                                    kind_name(g.kind),
                                    g.vmid,
                                    g.node,
                                    power_name(g.state)
                                ))
                                .size(13),
                            ]
                            .spacing(12)
                            .align_y(iced::Center),
                        )
                        .style(button::secondary)
                        .width(Fill)
                        .on_press(GuestMessage::Pick(i)),
                    );
                }
                if guests.is_empty() {
                    list = list.push(text("This token can't see any guests."));
                }
                column![scrollable(list), cancel].spacing(16).into()
            }
        };
        column![title, body].spacing(16).max_width(560).into()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use halo_proxmox_testserver::{Script, TestPveServer};

    use super::*;

    /// Runs the picker for `endpoint` the way a user would (trust the
    /// certificate, enter the test server's token) and picks `name`.
    pub(crate) async fn choose(core: &Arc<HaloCore>, endpoint: &str, name: &str) {
        let host = core
            .children(None)
            .unwrap()
            .into_iter()
            .find(|r| r.endpoints.iter().any(|e| e.id == endpoint))
            .expect("the computer")
            .id;
        let (mut picker, _) = GuestPicker::open(
            "vault".into(),
            host,
            "pve".into(),
            endpoint.into(),
            core.clone(),
        );
        for _ in 0..5 {
            let listed = core.clone().list_proxmox_guests(endpoint.into()).await;
            let _ = picker.update(GuestMessage::Listed(listed));
            match &picker.state {
                State::Certificate { .. } => {
                    let _ = picker.update(GuestMessage::Trust);
                }
                State::Token { .. } => {
                    let _ = picker.update(GuestMessage::TokenId("halo@pve!test".into()));
                    let _ = picker.update(GuestMessage::TokenSecret("halo-test-secret".into()));
                    let _ = picker.update(GuestMessage::SaveToken);
                }
                State::List(guests) => {
                    let i = guests
                        .iter()
                        .position(|g| g.name.as_deref() == Some(name))
                        .expect("the guest is listed");
                    let (_, outcome) = picker.update(GuestMessage::Pick(i));
                    assert!(matches!(outcome, Outcome::Picked));
                    return;
                }
                State::Failed(e) => panic!("the picker failed: {e}"),
                State::Loading => {}
            }
        }
        panic!("the picker never listed the guests");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_picker_trusts_saves_a_token_and_chooses_a_guest() {
        let server = TestPveServer::start(Script::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let (core, endpoint) =
            crate::tabs::tests::computer(&dir, halo_ffi::ProtocolTag::Proxmox, server.port());
        choose(&core, &endpoint, "db-01").await;

        let host = core.children(None).unwrap()[0].id.clone();
        let guest = core.proxmox_guest(host, endpoint).unwrap().unwrap();
        assert_eq!((guest.vmid, guest.node.as_str()), (101, "pve1"));
        assert_eq!(label(&guest), "db-01 (VM 101)");
        assert_eq!(
            core.credentials().unwrap()[0].username,
            "halo@pve!test",
            "the token is saved in the vault"
        );
    }
}

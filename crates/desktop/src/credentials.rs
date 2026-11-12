//! A vault's saved credentials: passwords, SSH keys and Proxmox API tokens.

use std::sync::Arc;

use halo_ffi::{
    CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, HaloCore, SecretInput,
    SshPublicKeyInfo,
};
use iced::widget::{button, checkbox, column, row, rule, scrollable, text, text_input};
use iced::{Element, Fill, Font, Task};
use zeroize::Zeroize;

/// What the pane shows.
enum Mode {
    List,
    /// A new or existing credential's fields. For an SSH key, `secret` is the
    /// path of a private key file to import (or replace the key with).
    Edit {
        id: Option<String>,
        kind: CredKindTag,
        name: String,
        username: String,
        domain: String,
        secret: String,
        passphrase: String,
        save_passphrase: bool,
    },
    /// A new key pair, made here.
    Generate {
        name: String,
        username: String,
    },
    PublicKey {
        name: String,
        info: SshPublicKeyInfo,
    },
    ConfirmDelete {
        id: String,
        name: String,
        used_by: u32,
    },
}

impl Drop for Mode {
    fn drop(&mut self) {
        if let Mode::Edit {
            secret, passphrase, ..
        } = self
        {
            secret.zeroize();
            passphrase.zeroize();
        }
    }
}

pub struct CredentialsPane {
    pub vault: String,
    core: Arc<HaloCore>,
    rows: Vec<CredentialRow>,
    mode: Mode,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CredentialsMessage {
    New(CredKindTag),
    Generate,
    Edit(String),
    Name(String),
    Username(String),
    Domain(String),
    Secret(String),
    Passphrase(String),
    SavePassphrase(bool),
    Save,
    ShowPublicKey(String),
    Copy(String),
    Delete(String),
    ConfirmDelete,
    Cancel,
    Close,
}

pub enum Outcome {
    Stay,
    /// Credentials changed; pickers elsewhere may need reloading.
    Changed,
    Close,
}

fn kind_name(kind: CredKindTag) -> &'static str {
    match kind {
        CredKindTag::Password => "Password",
        CredKindTag::SshKey => "SSH key",
        CredKindTag::ApiToken => "API token",
    }
}

/// `~/` at the start of a path is the home folder.
fn expand_home(path: &str) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::Path::new(&home).join(rest),
        _ => path.into(),
    }
}

impl CredentialsPane {
    pub fn open(vault: String, core: Arc<HaloCore>) -> Self {
        let mut pane = Self {
            vault,
            core,
            rows: Vec::new(),
            mode: Mode::List,
            error: None,
        };
        pane.reload();
        pane
    }

    fn reload(&mut self) {
        match self.core.credentials() {
            Ok(rows) => self.rows = rows,
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn done(&mut self, result: Result<(), String>) -> Outcome {
        match result {
            Ok(()) => {
                self.error = None;
                self.mode = Mode::List;
                self.reload();
                Outcome::Changed
            }
            Err(e) => {
                self.error = Some(e);
                Outcome::Stay
            }
        }
    }

    fn save(&mut self) -> Outcome {
        let result = match &self.mode {
            Mode::Edit {
                id,
                kind,
                name,
                username,
                domain,
                secret,
                passphrase,
                save_passphrase,
            } => {
                let passphrase = (!passphrase.is_empty()).then(|| passphrase.clone());
                match (id, kind) {
                    (None, CredKindTag::SshKey) => std::fs::read(expand_home(secret.trim()))
                        .map_err(|e| format!("Couldn't read {}: {e}", secret.trim()))
                        .and_then(|key| {
                            self.core
                                .import_ssh_key(
                                    name.clone(),
                                    username.clone(),
                                    key,
                                    passphrase,
                                    *save_passphrase,
                                )
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        }),
                    (None, kind) => self
                        .core
                        .create_credential(CredentialInput {
                            name: name.clone(),
                            username: username.clone(),
                            domain: (!domain.trim().is_empty()).then(|| domain.trim().to_owned()),
                            secret: match kind {
                                CredKindTag::ApiToken => SecretInput::ApiToken {
                                    secret: secret.clone(),
                                },
                                _ => SecretInput::Password {
                                    password: secret.clone(),
                                },
                            },
                        })
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                    (Some(id), kind) => {
                        // An empty secret keeps the saved one.
                        let new_secret = if secret.trim().is_empty() {
                            Ok(None)
                        } else {
                            match kind {
                                CredKindTag::Password => Ok(Some(SecretInput::Password {
                                    password: secret.clone(),
                                })),
                                CredKindTag::ApiToken => Ok(Some(SecretInput::ApiToken {
                                    secret: secret.clone(),
                                })),
                                CredKindTag::SshKey => {
                                    std::fs::read_to_string(expand_home(secret.trim()))
                                        .map(|private_key| {
                                            Some(SecretInput::SshKey {
                                                private_key,
                                                passphrase: passphrase.clone(),
                                            })
                                        })
                                        .map_err(|e| {
                                            format!("Couldn't read {}: {e}", secret.trim())
                                        })
                                }
                            }
                        };
                        new_secret.and_then(|secret| {
                            self.core
                                .update_credential(
                                    id.clone(),
                                    CredentialUpdate {
                                        name: Some(name.clone()),
                                        username: Some(username.clone()),
                                        domain: Some(domain.clone()),
                                        clear_domain: domain.trim().is_empty(),
                                        secret,
                                        kind: None,
                                    },
                                )
                                .map_err(|e| e.to_string())
                        })
                    }
                }
            }
            Mode::Generate { name, username } => {
                match self.core.generate_ssh_key(name.clone(), username.clone()) {
                    Ok(id) => {
                        // Show the new public key, to copy into authorized_keys.
                        let name = name.clone();
                        return match self.core.ssh_public_key(id) {
                            Ok(info) => {
                                self.reload();
                                self.error = None;
                                self.mode = Mode::PublicKey { name, info };
                                Outcome::Changed
                            }
                            Err(e) => self.done(Err(e.to_string())),
                        };
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
            _ => return Outcome::Stay,
        };
        self.done(result)
    }

    pub fn update(&mut self, message: CredentialsMessage) -> (Task<CredentialsMessage>, Outcome) {
        let edit_field = |mode: &mut Mode, f: &mut dyn FnMut(&mut Mode)| f(mode);
        let outcome = match message {
            CredentialsMessage::New(kind) => {
                self.error = None;
                self.mode = Mode::Edit {
                    id: None,
                    kind,
                    name: String::new(),
                    username: String::new(),
                    domain: String::new(),
                    secret: if kind == CredKindTag::SshKey {
                        "~/.ssh/id_ed25519".into()
                    } else {
                        String::new()
                    },
                    passphrase: String::new(),
                    save_passphrase: true,
                };
                Outcome::Stay
            }
            CredentialsMessage::Generate => {
                self.error = None;
                self.mode = Mode::Generate {
                    name: String::new(),
                    username: String::new(),
                };
                Outcome::Stay
            }
            CredentialsMessage::Edit(id) => {
                if let Some(r) = self.rows.iter().find(|r| r.id == id) {
                    self.error = None;
                    self.mode = Mode::Edit {
                        id: Some(id),
                        kind: r.kind,
                        name: r.name.clone(),
                        username: r.username.clone(),
                        domain: r.domain.clone().unwrap_or_default(),
                        secret: String::new(),
                        passphrase: String::new(),
                        save_passphrase: true,
                    };
                }
                Outcome::Stay
            }
            CredentialsMessage::Name(s) => {
                edit_field(&mut self.mode, &mut |m| match m {
                    Mode::Edit { name, .. } | Mode::Generate { name, .. } => *name = s.clone(),
                    _ => {}
                });
                Outcome::Stay
            }
            CredentialsMessage::Username(s) => {
                edit_field(&mut self.mode, &mut |m| match m {
                    Mode::Edit { username, .. } | Mode::Generate { username, .. } => {
                        *username = s.clone();
                    }
                    _ => {}
                });
                Outcome::Stay
            }
            CredentialsMessage::Domain(s) => {
                if let Mode::Edit { domain, .. } = &mut self.mode {
                    *domain = s;
                }
                Outcome::Stay
            }
            CredentialsMessage::Secret(s) => {
                if let Mode::Edit { secret, .. } = &mut self.mode {
                    *secret = s;
                }
                Outcome::Stay
            }
            CredentialsMessage::Passphrase(s) => {
                if let Mode::Edit { passphrase, .. } = &mut self.mode {
                    *passphrase = s;
                }
                Outcome::Stay
            }
            CredentialsMessage::SavePassphrase(on) => {
                if let Mode::Edit {
                    save_passphrase, ..
                } = &mut self.mode
                {
                    *save_passphrase = on;
                }
                Outcome::Stay
            }
            CredentialsMessage::Save => self.save(),
            CredentialsMessage::ShowPublicKey(id) => {
                let name = self
                    .rows
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                match self.core.ssh_public_key(id) {
                    Ok(info) => self.mode = Mode::PublicKey { name, info },
                    Err(e) => self.error = Some(e.to_string()),
                }
                Outcome::Stay
            }
            CredentialsMessage::Copy(s) => return (iced::clipboard::write(s), Outcome::Stay),
            CredentialsMessage::Delete(id) => {
                if let Some(r) = self.rows.iter().find(|r| r.id == id) {
                    self.mode = Mode::ConfirmDelete {
                        id,
                        name: r.name.clone(),
                        used_by: r.used_by,
                    };
                }
                Outcome::Stay
            }
            CredentialsMessage::ConfirmDelete => {
                let Mode::ConfirmDelete { id, .. } = &self.mode else {
                    return (Task::none(), Outcome::Stay);
                };
                let result = self
                    .core
                    .delete_credential(id.clone())
                    .map_err(|e| e.to_string());
                self.done(result)
            }
            CredentialsMessage::Cancel => {
                self.error = None;
                self.mode = Mode::List;
                Outcome::Stay
            }
            CredentialsMessage::Close => Outcome::Close,
        };
        (Task::none(), outcome)
    }

    pub fn view(&self) -> Element<'_, CredentialsMessage> {
        let mut body = column![].spacing(14).max_width(620);
        if let Some(e) = &self.error {
            body = body.push(text(e.as_str()));
        }
        let cancel = || {
            button("Cancel")
                .style(button::secondary)
                .on_press(CredentialsMessage::Cancel)
        };
        body = match &self.mode {
            Mode::List => body.push(self.list()),
            Mode::Edit {
                id,
                kind,
                name,
                username,
                domain,
                secret,
                passphrase,
                save_passphrase,
            } => {
                let title = match (id, kind) {
                    (None, CredKindTag::SshKey) => "Import an SSH Key".to_owned(),
                    (None, kind) => format!("New {}", kind_name(*kind)),
                    (Some(_), _) => format!("Edit {name}"),
                };
                let mut form = column![
                    text(title).size(22),
                    text_input("Name", name).on_input(CredentialsMessage::Name),
                    text_input(
                        if *kind == CredKindTag::ApiToken {
                            "Token ID (user@realm!name)"
                        } else {
                            "User name"
                        },
                        username
                    )
                    .on_input(CredentialsMessage::Username),
                ]
                .spacing(10);
                if *kind == CredKindTag::Password {
                    form = form.push(
                        text_input("Domain (optional)", domain)
                            .on_input(CredentialsMessage::Domain),
                    );
                }
                let replacing = id.is_some();
                form = match kind {
                    CredKindTag::SshKey => {
                        let mut f = form.push(
                            text_input(
                                if replacing {
                                    "Private key file to replace it with (optional)"
                                } else {
                                    "Private key file"
                                },
                                secret,
                            )
                            .on_input(CredentialsMessage::Secret),
                        );
                        f = f.push(
                            text_input("Key passphrase, if it has one", passphrase)
                                .secure(true)
                                .on_input(CredentialsMessage::Passphrase),
                        );
                        if !replacing {
                            f = f.push(
                                checkbox(*save_passphrase)
                                    .label("Save the passphrase in this vault")
                                    .on_toggle(CredentialsMessage::SavePassphrase),
                            );
                        }
                        f
                    }
                    kind => form.push(
                        text_input(
                            match (kind, replacing) {
                                (CredKindTag::ApiToken, false) => "Secret",
                                (CredKindTag::ApiToken, true) => "New secret (empty keeps it)",
                                (_, false) => "Password",
                                (_, true) => "New password (empty keeps it)",
                            },
                            secret,
                        )
                        .secure(true)
                        .on_input(CredentialsMessage::Secret)
                        .on_submit(CredentialsMessage::Save),
                    ),
                };
                body.push(form.push(
                    row![cancel(), button("Save").on_press(CredentialsMessage::Save)].spacing(12),
                ))
            }
            Mode::Generate { name, username } => {
                body.push(
                    column![
                    text("New SSH Key").size(22),
                    text(
                        "Halo makes an Ed25519 key pair and keeps the private key in this vault. \
                         Add the public key it shows next to the server's authorized_keys."
                    ),
                    text_input("Name", name).on_input(CredentialsMessage::Name),
                    text_input("User name", username)
                        .on_input(CredentialsMessage::Username)
                        .on_submit(CredentialsMessage::Save),
                    row![cancel(), button("Create Key").on_press(CredentialsMessage::Save)]
                        .spacing(12),
                ]
                    .spacing(10),
                )
            }
            Mode::PublicKey { name, info } => body.push(
                column![
                    text(format!("{name}'s public key")).size(22),
                    text(format!("{} {}", info.key_type, info.fingerprint)).size(13),
                    text(info.line.as_str()).font(Font::MONOSPACE).size(13),
                    row![
                        button("Copy")
                            .style(button::secondary)
                            .on_press(CredentialsMessage::Copy(info.line.clone())),
                        button("Done").on_press(CredentialsMessage::Cancel),
                    ]
                    .spacing(12),
                ]
                .spacing(10),
            ),
            Mode::ConfirmDelete { name, used_by, .. } => body.push(
                column![
                    text(format!("Delete {name}?")).size(22),
                    text(match used_by {
                        0 => "Nothing uses it.".to_owned(),
                        1 => "One computer or folder uses it; it will ask when connecting.".into(),
                        n => format!(
                            "{n} computers or folders use it; they will ask when connecting."
                        ),
                    }),
                    row![
                        cancel(),
                        button("Delete")
                            .style(button::danger)
                            .on_press(CredentialsMessage::ConfirmDelete),
                    ]
                    .spacing(12),
                ]
                .spacing(10),
            ),
        };
        scrollable(body).into()
    }

    fn list(&self) -> Element<'_, CredentialsMessage> {
        // A shared vault's member: a Viewer edits nothing, and only a member
        // with every credential creates or deletes them.
        let access = self.core.access();
        let can_edit = access.as_ref().is_none_or(|a| a.can_edit);
        let can_create = access.as_ref().is_none_or(|a| a.can_create_credentials);
        let mut list = column![row![
            text("Credentials").size(24).width(Fill),
            button("Done").on_press(CredentialsMessage::Close),
        ]
        .align_y(iced::Center)]
        .spacing(8);
        if !can_create {
            list = list.push(
                text(if can_edit {
                    "You can change the credentials shared with you, but not add or delete them."
                } else {
                    "You can view these credentials but not change them."
                })
                .size(13),
            );
        }
        if can_create {
            list = list.push(
                row![
                    button(text("New Password").size(13))
                        .style(button::secondary)
                        .on_press(CredentialsMessage::New(CredKindTag::Password)),
                    button(text("New SSH Key").size(13))
                        .style(button::secondary)
                        .on_press(CredentialsMessage::Generate),
                    button(text("Import SSH Key").size(13))
                        .style(button::secondary)
                        .on_press(CredentialsMessage::New(CredKindTag::SshKey)),
                    button(text("New API Token").size(13))
                        .style(button::secondary)
                        .on_press(CredentialsMessage::New(CredKindTag::ApiToken)),
                ]
                .spacing(8)
                .wrap()
                .vertical_spacing(8),
            );
        }
        list = list.push(rule::horizontal(1));
        if self.rows.is_empty() {
            list = list.push(text(
                "No saved credentials yet. Sign-in prompts can save them too.",
            ));
        }
        for r in &self.rows {
            let mut detail = kind_name(r.kind).to_owned();
            if !r.username.is_empty() {
                detail = format!("{detail} · {}", r.username);
            }
            if let Some(d) = &r.domain {
                detail = format!("{detail} · {d}");
            }
            detail = format!(
                "{detail} · {}",
                match r.used_by {
                    0 => "unused".to_owned(),
                    1 => "used once".into(),
                    n => format!("used {n} times"),
                }
            );
            let mut line = row![column![text(r.name.as_str()), text(detail).size(12)]
                .spacing(2)
                .width(Fill)]
            .spacing(6)
            .align_y(iced::Center);
            if r.kind == CredKindTag::SshKey {
                line = line.push(
                    button(text("Public Key").size(13))
                        .style(button::text)
                        .on_press(CredentialsMessage::ShowPublicKey(r.id.clone())),
                );
            }
            if can_edit {
                line = line.push(
                    button(text("Edit").size(13))
                        .style(button::text)
                        .on_press(CredentialsMessage::Edit(r.id.clone())),
                );
            }
            if can_create {
                line = line.push(
                    button(text("Delete").size(13))
                        .style(button::text)
                        .on_press(CredentialsMessage::Delete(r.id.clone())),
                );
            }
            list = list.push(line);
        }
        list.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(dir: &tempfile::TempDir) -> Arc<HaloCore> {
        let registry =
            halo_ffi::VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let entry = registry.create_local("Test".into()).unwrap();
        let core = registry.core(entry.id).unwrap();
        core.create_vault("correct horse battery staple 42".into())
            .unwrap();
        core
    }

    fn type_into(p: &mut CredentialsPane, messages: Vec<CredentialsMessage>) {
        for m in messages {
            let _ = p.update(m);
        }
    }

    #[test]
    fn a_password_is_created_edited_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(&dir);
        let mut p = CredentialsPane::open("v".into(), core.clone());
        type_into(
            &mut p,
            vec![
                CredentialsMessage::New(CredKindTag::Password),
                CredentialsMessage::Name("admin".into()),
                CredentialsMessage::Username("root".into()),
                CredentialsMessage::Secret("pw".into()),
                CredentialsMessage::Save,
            ],
        );
        assert!(p.error.is_none(), "{:?}", p.error);
        assert_eq!(p.rows.len(), 1);
        let id = p.rows[0].id.clone();

        type_into(
            &mut p,
            vec![
                CredentialsMessage::Edit(id.clone()),
                CredentialsMessage::Username("administrator".into()),
                CredentialsMessage::Domain("CORP".into()),
                CredentialsMessage::Save,
            ],
        );
        let row = &core.credentials().unwrap()[0];
        assert_eq!(
            (row.username.as_str(), row.domain.as_deref()),
            ("administrator", Some("CORP"))
        );

        type_into(
            &mut p,
            vec![
                CredentialsMessage::Delete(id),
                CredentialsMessage::ConfirmDelete,
            ],
        );
        assert!(core.credentials().unwrap().is_empty());
    }

    #[test]
    fn a_generated_key_shows_its_public_half_and_an_imported_one_is_read_from_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let core = core(&dir);
        let mut p = CredentialsPane::open("v".into(), core.clone());
        type_into(
            &mut p,
            vec![
                CredentialsMessage::Generate,
                CredentialsMessage::Name("laptop".into()),
                CredentialsMessage::Username("me".into()),
                CredentialsMessage::Save,
            ],
        );
        let Mode::PublicKey { info, .. } = &p.mode else {
            panic!("the public key is shown: {:?}", p.error);
        };
        assert!(info.line.starts_with("ssh-ed25519 "));
        assert!(info.fingerprint.starts_with("SHA256:"));

        // Import a key file: an OpenSSH private key made the same way.
        let public = info.line.clone();
        let file = dir.path().join("id_test");
        let key = halo_ssh_testserver::random_key()
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap();
        std::fs::write(&file, key.as_bytes()).unwrap();
        type_into(
            &mut p,
            vec![
                CredentialsMessage::New(CredKindTag::SshKey),
                CredentialsMessage::Name("imported".into()),
                CredentialsMessage::Secret(file.to_string_lossy().into_owned()),
                CredentialsMessage::Save,
            ],
        );
        assert!(p.error.is_none(), "{:?}", p.error);
        let names: Vec<String> = core
            .credentials()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(names.contains(&"imported".to_owned()) && names.contains(&"laptop".to_owned()));
        assert!(!public.is_empty());
    }
}

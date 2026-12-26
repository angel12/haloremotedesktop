//! One vault's page: its name, passphrase and Recovery Key, backups and
//! snapshots, and removing it.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use halo_ffi::{HaloCore, SnapshotInfo, VaultKind, VaultRegistry, VaultState};
use iced::widget::{button, column, container, row, text, Column};
use iced::{Element, Fill, Font, Task};
use zeroize::{Zeroize, Zeroizing};

use crate::keys::KeyStore;
use crate::ui::{self, Icon};
use crate::worker::blocking;

enum Mode {
    Overview,
    Rename(String),
    ChangePassphrase {
        old: String,
        new: String,
        confirm: String,
    },
    /// Make a new Recovery Key (the old one stops working).
    NewRecoveryKey {
        passphrase: String,
    },
    /// Forgot the passphrase: set a new one with the Recovery Key.
    ResetPassphrase {
        code: String,
        new: String,
        confirm: String,
    },
    /// A Recovery Key to write down, shown once.
    ShowRecoveryKey(RecoveryKey),
    Export {
        path: String,
        /// Only for a vault whose backup needs its own passphrase (a server vault).
        passphrase: String,
    },
    Restore {
        path: String,
    },
    Remove {
        delete_data: bool,
    },
}

impl Drop for Mode {
    fn drop(&mut self) {
        match self {
            Mode::ChangePassphrase { old, new, confirm } => {
                old.zeroize();
                new.zeroize();
                confirm.zeroize();
            }
            Mode::NewRecoveryKey { passphrase } | Mode::Export { passphrase, .. } => {
                passphrase.zeroize();
            }
            Mode::ResetPassphrase { code, new, confirm } => {
                code.zeroize();
                new.zeroize();
                confirm.zeroize();
            }
            _ => {}
        }
    }
}

pub struct VaultPane {
    pub vault: String,
    name: String,
    kind: VaultKind,
    registry: Arc<VaultRegistry>,
    core: Arc<HaloCore>,
    mode: Mode,
    busy: bool,
    error: Option<String>,
    done: Option<String>,
    snapshots: Vec<SnapshotInfo>,
}

#[derive(Debug, Clone)]
pub enum VaultMessage {
    Show(Section),
    Field(Which, String),
    DeleteData(bool),
    Submit,
    /// A slow step finished: a message to show, or the Recovery Key to show.
    Finished(Result<Finish, String>),
    RestoreSnapshot(String),
    Copy,
    Cancel,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Rename,
    ChangePassphrase,
    NewRecoveryKey,
    ResetPassphrase,
    Export,
    Restore,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    First,
    Second,
    Third,
}

/// A server vault export has its own passphrase and key, independent of the account.
#[derive(Clone, Default)]
pub struct RecoveryKey {
    pub code: Zeroizing<String>,
    pub backup: Option<String>,
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryKey(***)")
    }
}

#[derive(Debug, Clone)]
pub enum Finish {
    Message(String),
    RecoveryKey(RecoveryKey),
    /// Restored: the vault is locked now and must be unlocked with the backup's
    /// passphrase.
    Restored,
}

pub enum Outcome {
    Stay,
    /// The vault's name or contents changed.
    Changed,
    /// Restored from a backup; the vault is locked now.
    Locked,
    Removed,
    Close,
}

/// A backup's default file name, as the Mac app names it.
fn backup_name(vault: &str, now: DateTime<Utc>) -> String {
    let safe: String = vault
        .chars()
        .map(|c| {
            if "/\\:".contains(c) || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let safe = if safe.chars().all(|c| c == '.') {
        "Vault".to_owned()
    } else {
        safe
    };
    let day = now.max(DateTime::UNIX_EPOCH).date_naive();
    format!("{safe} Backup {day}.halobackup")
}

/// `~/` at the start of a path is the home folder.
fn expand_home(path: &str) -> String {
    match (path.trim().strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => std::path::Path::new(&home)
            .join(rest)
            .to_string_lossy()
            .into_owned(),
        _ => path.trim().to_owned(),
    }
}

impl VaultPane {
    pub fn open(
        vault: String,
        name: String,
        kind: VaultKind,
        registry: Arc<VaultRegistry>,
        core: Arc<HaloCore>,
    ) -> Self {
        let snapshots = core.list_snapshots().unwrap_or_default();
        Self {
            vault,
            name,
            kind,
            registry,
            core,
            mode: Mode::Overview,
            busy: false,
            error: None,
            done: None,
            snapshots,
        }
    }

    pub fn take_recovery_key(&mut self) -> Option<RecoveryKey> {
        let Mode::ShowRecoveryKey(key) = &mut self.mode else {
            return None;
        };
        Some(std::mem::take(key))
    }

    fn unlocked(&self) -> bool {
        self.core.state() == VaultState::Unlocked
    }

    fn show(&mut self, section: Section) {
        self.error = None;
        self.done = None;
        self.mode = match section {
            Section::Rename => Mode::Rename(self.name.clone()),
            Section::ChangePassphrase => Mode::ChangePassphrase {
                old: String::new(),
                new: String::new(),
                confirm: String::new(),
            },
            Section::NewRecoveryKey => Mode::NewRecoveryKey {
                passphrase: String::new(),
            },
            Section::ResetPassphrase => Mode::ResetPassphrase {
                code: String::new(),
                new: String::new(),
                confirm: String::new(),
            },
            Section::Export => Mode::Export {
                path: format!("~/Documents/{}", backup_name(&self.name, Utc::now())),
                passphrase: String::new(),
            },
            Section::Restore => Mode::Restore {
                path: String::new(),
            },
            Section::Remove => Mode::Remove { delete_data: false },
        };
    }

    fn field(&mut self, which: Which, value: String) {
        let slot = match (&mut self.mode, which) {
            (Mode::Rename(s), _)
            | (Mode::NewRecoveryKey { passphrase: s }, _)
            | (Mode::Restore { path: s }, _)
            | (Mode::Export { path: s, .. }, Which::First)
            | (Mode::Export { passphrase: s, .. }, _)
            | (Mode::ChangePassphrase { old: s, .. }, Which::First)
            | (Mode::ChangePassphrase { new: s, .. }, Which::Second)
            | (Mode::ChangePassphrase { confirm: s, .. }, Which::Third)
            | (Mode::ResetPassphrase { code: s, .. }, Which::First)
            | (Mode::ResetPassphrase { new: s, .. }, Which::Second)
            | (Mode::ResetPassphrase { confirm: s, .. }, Which::Third) => s,
            _ => return,
        };
        *slot = value;
    }

    /// Runs `work` off the UI thread.
    fn slow(
        &mut self,
        work: impl FnOnce() -> Result<Finish, String> + Send + 'static,
    ) -> Task<VaultMessage> {
        self.busy = true;
        self.error = None;
        Task::perform(blocking(work), VaultMessage::Finished)
    }

    fn submit(&mut self) -> (Task<VaultMessage>, Outcome) {
        let core = self.core.clone();
        let mismatch = || Err::<(), String>("The new passphrases don't match.".into());
        match &self.mode {
            Mode::Rename(name) => match self.registry.rename(self.vault.clone(), name.clone()) {
                Ok(()) => {
                    self.name = name.trim().to_owned();
                    self.mode = Mode::Overview;
                    self.done = Some("Renamed.".into());
                    return (Task::none(), Outcome::Changed);
                }
                Err(e) => self.error = Some(e.to_string()),
            },
            Mode::ChangePassphrase { old, new, confirm } => {
                if new != confirm {
                    self.error = mismatch().err();
                } else {
                    let (old, new) = (old.clone(), new.clone());
                    let task = self.slow(move || {
                        core.change_passphrase(old, new)
                            .map(|()| Finish::Message("The passphrase is changed.".into()))
                            .map_err(|e| e.to_string())
                    });
                    return (task, Outcome::Stay);
                }
            }
            Mode::NewRecoveryKey { passphrase } => {
                let passphrase = passphrase.clone();
                let task = self.slow(move || {
                    core.regenerate_recovery_key(passphrase)
                        .map(|code| {
                            Finish::RecoveryKey(RecoveryKey {
                                code: Zeroizing::new(code),
                                backup: None,
                            })
                        })
                        .map_err(|e| e.to_string())
                });
                return (task, Outcome::Stay);
            }
            Mode::ResetPassphrase { code, new, confirm } => {
                if new != confirm {
                    self.error = mismatch().err();
                } else {
                    let (code, new) = (code.clone(), new.clone());
                    let task = self.slow(move || {
                        core.reset_passphrase_with_recovery(code, new)
                            .map(|()| Finish::Message("The passphrase is changed.".into()))
                            .map_err(|e| e.to_string())
                    });
                    return (task, Outcome::Stay);
                }
            }
            Mode::Export { path, passphrase } => {
                let path = expand_home(path);
                let passphrase = passphrase.clone();
                let task = self.slow(move || {
                    if let Some(parent) = std::path::Path::new(&path).parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    if core.backup_needs_passphrase().map_err(|e| e.to_string())? {
                        if passphrase.is_empty() {
                            return Err("This vault's backup needs a passphrase of its own.".into());
                        }
                        core.export_backup_with_passphrase(path.clone(), passphrase)
                            .map(|code| {
                                Finish::RecoveryKey(RecoveryKey {
                                    code: Zeroizing::new(code),
                                    backup: Some(path),
                                })
                            })
                            .map_err(|e| e.to_string())
                    } else {
                        core.export_backup(path.clone())
                            .map(|()| Finish::Message(format!("Saved a backup to {path}.")))
                            .map_err(|e| e.to_string())
                    }
                });
                return (task, Outcome::Stay);
            }
            Mode::Restore { path } => {
                let path = expand_home(path);
                return (self.restore(path), Outcome::Stay);
            }
            Mode::Remove { delete_data } => {
                return match self.registry.remove(self.vault.clone(), *delete_data) {
                    Ok(()) => {
                        // Its remembered key goes too; failing that isn't fatal.
                        let _ = KeyStore::delete(&self.vault);
                        (Task::none(), Outcome::Removed)
                    }
                    Err(e) => {
                        self.error = Some(e.to_string());
                        (Task::none(), Outcome::Stay)
                    }
                };
            }
            _ => {}
        }
        (Task::none(), Outcome::Stay)
    }

    fn restore(&mut self, path: String) -> Task<VaultMessage> {
        let core = self.core.clone();
        self.slow(move || {
            core.restore_backup(path)
                .map(|()| Finish::Restored)
                .map_err(|e| e.to_string())
        })
    }

    pub fn update(&mut self, message: VaultMessage) -> (Task<VaultMessage>, Outcome) {
        // A restore or key change cannot be cancelled once the worker starts.
        if self.busy && !matches!(message, VaultMessage::Finished(_)) {
            return (Task::none(), Outcome::Stay);
        }
        match message {
            VaultMessage::Show(section) => self.show(section),
            VaultMessage::Field(which, value) => self.field(which, value),
            VaultMessage::DeleteData(on) => {
                if let Mode::Remove { delete_data } = &mut self.mode {
                    *delete_data = on;
                }
            }
            VaultMessage::Submit => return self.submit(),
            VaultMessage::Finished(result) => {
                self.busy = false;
                self.snapshots = self.core.list_snapshots().unwrap_or_default();
                match result {
                    Ok(Finish::Message(m)) => {
                        self.mode = Mode::Overview;
                        self.done = Some(m);
                    }
                    Ok(Finish::RecoveryKey(code)) => self.mode = Mode::ShowRecoveryKey(code),
                    Ok(Finish::Restored) => {
                        self.mode = Mode::Overview;
                        return (Task::none(), Outcome::Locked);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            VaultMessage::RestoreSnapshot(path) => {
                return (self.restore(path), Outcome::Stay);
            }
            VaultMessage::Copy => {
                if let Mode::ShowRecoveryKey(key) = &self.mode {
                    if self.unlocked() {
                        return (iced::clipboard::write(key.code.to_string()), Outcome::Stay);
                    }
                }
            }
            VaultMessage::Cancel => {
                self.error = None;
                self.mode = Mode::Overview;
            }
            VaultMessage::Close => return (Task::none(), Outcome::Close),
        }
        (Task::none(), Outcome::Stay)
    }

    pub fn view(&self) -> Element<'_, VaultMessage> {
        let mut body = column![].spacing(ui::SPACE_M);
        if let Some(e) = &self.error {
            body = body.push(ui::error(e.as_str()));
        }
        if let Some(d) = &self.done {
            body = body.push(ui::footnote(d.as_str()));
        }
        fn field<'a>(
            placeholder: &'static str,
            value: &'a str,
            which: Which,
            secure: bool,
        ) -> iced::widget::TextInput<'a, VaultMessage> {
            ui::field(placeholder, value)
                .secure(secure)
                .on_input(move |s| VaultMessage::Field(which, s))
                .on_submit(VaultMessage::Submit)
        }
        // A titled form: its sections, then Cancel and the default verb.
        fn form_view<'a>(
            busy: bool,
            heading: String,
            sections: Vec<Element<'a, VaultMessage>>,
            verb: &'static str,
            danger: bool,
        ) -> Column<'a, VaultMessage> {
            let label = if busy { "Working…" } else { verb };
            let on_press = (!busy).then_some(VaultMessage::Submit);
            let go = if danger {
                ui::primary_button(label, on_press).style(ui::destructive_prominent)
            } else {
                ui::primary_button(label, on_press)
            };
            let mut c = column![ui::title(heading)].spacing(ui::SPACE_M);
            for s in sections {
                c = c.push(s);
            }
            c.push(ui::dialog_buttons(
                (!busy).then_some(("Cancel", VaultMessage::Cancel)),
                go,
            ))
        }
        let form = |heading: String, sections, verb, danger| {
            form_view(self.busy, heading, sections, verb, danger)
        };
        let note = |s: &'static str| Some(ui::footnote(s).into());
        body = match &self.mode {
            Mode::Overview => body.push(self.overview()),
            Mode::Rename(name) => body.push(form(
                "Rename".into(),
                vec![ui::section(
                    None,
                    vec![ui::form_row(
                        "Name",
                        field("Name", name, Which::First, false),
                    )],
                    None,
                )],
                "Rename",
                false,
            )),
            Mode::ChangePassphrase { old, new, confirm } => body.push(form(
                "Change Passphrase".into(),
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row(
                            "Current",
                            field("Current passphrase", old, Which::First, true),
                        ),
                        ui::form_row("New", field("New passphrase", new, Which::Second, true)),
                        ui::form_row(
                            "Confirm",
                            field("Confirm the new passphrase", confirm, Which::Third, true),
                        ),
                    ],
                    None,
                )],
                "Change",
                false,
            )),
            Mode::NewRecoveryKey { passphrase } => body.push(form(
                "New Recovery Key".into(),
                vec![ui::section(
                    None,
                    vec![ui::form_row(
                        "Passphrase",
                        field("Passphrase", passphrase, Which::First, true),
                    )],
                    note("The current Recovery Key stops working. Enter the passphrase to go on."),
                )],
                "Make a New Key",
                true,
            )),
            Mode::ResetPassphrase { code, new, confirm } => body.push(form(
                "Reset Passphrase".into(),
                vec![ui::section(
                    None,
                    vec![
                        ui::form_row(
                            "Recovery Key",
                            field("Recovery Key", code, Which::First, false),
                        ),
                        ui::form_row("New", field("New passphrase", new, Which::Second, true)),
                        ui::form_row(
                            "Confirm",
                            field("Confirm the new passphrase", confirm, Which::Third, true),
                        ),
                    ],
                    note("Forgot it? The Recovery Key sets a new one."),
                )],
                "Reset",
                true,
            )),
            Mode::ShowRecoveryKey(_) if !self.unlocked() => body.push(self.overview()),
            Mode::ShowRecoveryKey(key) => body.push(
                column![
                    ui::title(if key.backup.is_some() { "Backup Recovery Key" } else { "Your New Vault Recovery Key" }),
                    ui::footnote(match &key.backup {
                        Some(path) => format!("This key unlocks only the backup at {path}. Save it with the backup passphrase."),
                        None => "Write it down or save it in a password manager now. It won't be shown again.".to_owned(),
                    }),
                    container(
                        row![
                            text(key.code.as_str())
                                .font(Font::MONOSPACE)
                                .size(ui::TITLE3)
                                .width(Fill),
                            ui::secondary_button("Copy", Some(VaultMessage::Copy)),
                        ]
                        .spacing(ui::SPACE_S)
                        .align_y(iced::Center)
                    )
                    .padding(ui::SPACE_M)
                    .width(Fill)
                    .style(ui::code_style),
                    ui::dialog_buttons(
                        None,
                        ui::primary_button("I've Saved It", Some(VaultMessage::Cancel))
                    ),
                ]
                .spacing(ui::SPACE_M),
            ),
            Mode::Export { path, passphrase } => {
                let needs = self.core.backup_needs_passphrase().unwrap_or(false);
                let mut rows = vec![ui::form_row(
                    "File",
                    field("File", path, Which::First, false),
                )];
                if needs {
                    rows.push(ui::form_row(
                        "Backup passphrase",
                        field("Backup passphrase", passphrase, Which::Second, true),
                    ));
                }
                let footer = if needs {
                    "A backup is the whole vault, still encrypted. This vault opens with your \
                     server account, so its backup gets a passphrase and Recovery Key of its own."
                } else {
                    "A backup is the whole vault, still encrypted. It opens with this vault's \
                     passphrase or Recovery Key."
                };
                body.push(form(
                    "Save a Backup".into(),
                    vec![ui::section(None, rows, note(footer))],
                    "Save",
                    false,
                ))
            }
            Mode::Restore { path } => body.push(form(
                "Restore from a Backup".into(),
                vec![ui::section(
                    None,
                    vec![ui::form_row(
                        "Backup file",
                        field("Backup file", path, Which::First, false),
                    )],
                    note(
                        "Replaces everything in this vault with the backup. A snapshot of it is \
                         kept first. The vault then locks: unlock it with the backup's passphrase.",
                    ),
                )],
                "Replace with Backup",
                true,
            )),
            Mode::Remove { delete_data } => body.push(form(
                format!("Remove {}?", self.name),
                vec![ui::section(
                    None,
                    vec![ui::form_row(
                        "Also delete its data from this computer",
                        ui::switch(*delete_data).on_toggle(VaultMessage::DeleteData),
                    )],
                    note(
                        "It leaves Halo's list. Open sessions to its computers end. Deleting its \
                         data can't be undone.",
                    ),
                )],
                "Remove",
                true,
            )),
        };
        body.into()
    }

    fn overview(&self) -> Element<'_, VaultMessage> {
        let (kind_icon, kind) = match &self.kind {
            VaultKind::Local => (Icon::HardDrive, "Kept on this computer.".to_owned()),
            VaultKind::Icloud => (
                Icon::Cloud,
                "An iCloud vault: it doesn't sync on Linux.".into(),
            ),
            VaultKind::Server { url, .. } => (Icon::Server, format!("Synced with {url}.")),
        };
        let unlocked = self.unlocked();
        let nav = |label: &'static str, section: Section, enabled: bool| {
            button(
                row![
                    ui::body(label).width(Fill),
                    ui::icon(Icon::ChevronRight, ui::CALLOUT).style(ui::secondary_text),
                ]
                .align_y(iced::Center),
            )
            .width(Fill)
            .padding([2, 0])
            .style(ui::list_row(false))
            .on_press_maybe((enabled && !self.busy).then_some(VaultMessage::Show(section)))
            .into()
        };
        let can_rename = unlocked && self.core.access().is_none_or(|a| a.can_manage);
        let mut c = column![row![
            ui::tinted_icon(kind_icon, 22.0),
            column![ui::title(self.name.as_str()), ui::caption(kind)].spacing(2),
        ]
        .spacing(ui::SPACE_M)
        .align_y(iced::Center),]
        .spacing(ui::SPACE_M);
        if !unlocked {
            c = c.push(ui::footnote("Unlock the vault to change it or back it up."));
        }
        c = c.push(ui::section(
            Some("Vault"),
            vec![
                // A shared vault's settings are a Manager's to change.
                nav("Rename", Section::Rename, can_rename),
                nav("Change Passphrase", Section::ChangePassphrase, unlocked),
                nav("New Recovery Key", Section::NewRecoveryKey, unlocked),
                nav("Forgot Passphrase", Section::ResetPassphrase, unlocked),
            ],
            None,
        ));
        let mut backups = vec![
            nav("Save a Backup…", Section::Export, unlocked),
            nav("Restore from a Backup…", Section::Restore, true),
        ];
        for s in &self.snapshots {
            let mut label = crate::dates::ago(s.taken_at_ms / 1000);
            if s.pre_restore {
                label.push_str(" (before a restore)");
            }
            backups.push(
                row![
                    ui::body(label).width(Fill),
                    ui::link_button(
                        "Restore",
                        (!self.busy).then(|| VaultMessage::RestoreSnapshot(s.path.clone())),
                    ),
                ]
                .align_y(iced::Center)
                .into(),
            );
        }
        let footer = (!self.snapshots.is_empty())
            .then(|| ui::footnote("Snapshots Halo kept on this computer are listed last.").into());
        c = c.push(ui::section(Some("Backups"), backups, footer));
        c.push(row![ui::destructive_button(
            "Remove Vault…",
            (!self.busy).then_some(VaultMessage::Show(Section::Remove))
        )])
        .push(ui::dialog_buttons(
            None,
            ui::primary_button("Done", (!self.busy).then_some(VaultMessage::Close)),
        ))
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "correct horse battery staple 42";

    fn pane(dir: &tempfile::TempDir) -> (VaultPane, Arc<VaultRegistry>) {
        let registry = VaultRegistry::open(dir.path().to_string_lossy().into_owned()).unwrap();
        let entry = registry.create_local("Home".into()).unwrap();
        let core = registry.core(entry.id.clone()).unwrap();
        core.create_vault(PASS.into()).unwrap();
        let pane = VaultPane::open(
            entry.id,
            "Home".into(),
            VaultKind::Local,
            registry.clone(),
            core,
        );
        (pane, registry)
    }

    /// Runs a slow step's work here, as the task would.
    fn finish(p: &mut VaultPane, work: Result<Finish, String>) -> Outcome {
        p.update(VaultMessage::Finished(work)).1
    }

    #[test]
    fn backup_names_follow_the_mac_app() {
        let now = "2024-02-29T23:59:59Z".parse().unwrap();
        assert_eq!(
            backup_name("Home/Work", now),
            "Home-Work Backup 2024-02-29.halobackup"
        );
        let before_epoch = DateTime::from_timestamp(-1, 0).unwrap();
        assert_eq!(
            backup_name("..", before_epoch),
            "Vault Backup 1970-01-01.halobackup"
        );
    }

    #[test]
    fn rename_and_mismatched_passphrases_are_handled_here() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, registry) = pane(&dir);
        let _ = p.update(VaultMessage::Show(Section::Rename));
        let _ = p.update(VaultMessage::Field(Which::First, "Office".into()));
        let (_, outcome) = p.update(VaultMessage::Submit);
        assert!(matches!(outcome, Outcome::Changed));
        assert_eq!(registry.vaults()[0].name, "Office");
        assert_eq!(p.core.vault_name().unwrap().as_deref(), Some("Office"));

        let _ = p.update(VaultMessage::Show(Section::ChangePassphrase));
        let _ = p.update(VaultMessage::Field(Which::First, PASS.into()));
        let _ = p.update(VaultMessage::Field(
            Which::Second,
            "new one 12345 abc".into(),
        ));
        let _ = p.update(VaultMessage::Field(Which::Third, "different".into()));
        let _ = p.update(VaultMessage::Submit);
        assert!(p.error.as_deref().unwrap().contains("don't match"));
        assert!(!p.busy, "nothing slow was started");
        p.busy = true;
        for action in [
            VaultMessage::Cancel,
            VaultMessage::Close,
            VaultMessage::Show(Section::Remove),
        ] {
            assert!(matches!(p.update(action).1, Outcome::Stay));
            assert!(matches!(p.mode, Mode::ChangePassphrase { .. }));
        }
        assert!(matches!(
            finish(&mut p, Ok(Finish::Message("done".into()))),
            Outcome::Stay
        ));
        assert!(!p.busy);
        assert!(matches!(p.mode, Mode::Overview));
    }

    #[test]
    fn a_backup_is_saved_and_restored_leaving_the_vault_locked() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, _) = pane(&dir);
        let file = dir.path().join("out").join("home.halobackup");
        p.core
            .create_folder(None, "kept".into(), halo_ffi::Position::End)
            .unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        p.core
            .export_backup(file.to_string_lossy().into_owned())
            .unwrap();
        assert!(file.exists());
        p.core
            .create_folder(None, "after".into(), halo_ffi::Position::End)
            .unwrap();

        let restored = p
            .core
            .restore_backup(file.to_string_lossy().into_owned())
            .map(|()| Finish::Restored)
            .map_err(|e| e.to_string());
        assert!(matches!(finish(&mut p, restored), Outcome::Locked));
        assert_eq!(p.core.state(), VaultState::Locked);
        assert!(
            p.snapshots.iter().any(|s| s.pre_restore),
            "a snapshot was kept first"
        );
        p.core.unlock_with_passphrase(PASS.into()).unwrap();
        let names: Vec<String> = p
            .core
            .children(None)
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(
            names,
            ["kept"],
            "the backup's contents, not the later folder"
        );
    }

    #[test]
    fn removing_takes_the_vault_off_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, registry) = pane(&dir);
        let _ = p.update(VaultMessage::Show(Section::Remove));
        let _ = p.update(VaultMessage::DeleteData(true));
        let (_, outcome) = p.update(VaultMessage::Submit);
        assert!(matches!(outcome, Outcome::Removed));
        assert!(registry.vaults().is_empty());
    }
}

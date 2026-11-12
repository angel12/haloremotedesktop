//! One vault's page: its name, passphrase and Recovery Key, backups and
//! snapshots, and removing it.

use std::sync::Arc;

use halo_ffi::{HaloCore, SnapshotInfo, VaultKind, VaultRegistry, VaultState};
use iced::widget::{button, checkbox, column, row, rule, scrollable, text, text_input};
use iced::{Element, Fill, Font, Task};
use zeroize::Zeroize;

use crate::keys::KeyStore;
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
    ShowRecoveryKey(String),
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
            Mode::ShowRecoveryKey(code) => code.zeroize(),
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
    Copy(String),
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

#[derive(Debug, Clone)]
pub enum Finish {
    Message(String),
    RecoveryKey(String),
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
fn backup_name(vault: &str) -> String {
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
    let day = chrono_day();
    format!("{safe} Backup {day}.halobackup")
}

/// Today's date as YYYY-MM-DD, in UTC.
fn chrono_day() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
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

fn when(ms: i64) -> String {
    let secs = ms / 1000;
    let ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
        - secs;
    let ago_in = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match ago {
        ..=59 => "just now".into(),
        60..=3599 => ago_in(ago / 60, "minute"),
        3600..=86_399 => ago_in(ago / 3600, "hour"),
        _ => ago_in(ago / 86_400, "day"),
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
                path: format!("~/Documents/{}", backup_name(&self.name)),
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
                        .map(Finish::RecoveryKey)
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
                        core.export_backup_with_passphrase(path, passphrase)
                            .map(Finish::RecoveryKey)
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
        match message {
            VaultMessage::Show(section) => self.show(section),
            VaultMessage::Field(which, value) => self.field(which, value),
            VaultMessage::DeleteData(on) => {
                if let Mode::Remove { delete_data } = &mut self.mode {
                    *delete_data = on;
                }
            }
            VaultMessage::Submit if !self.busy => return self.submit(),
            VaultMessage::Submit => {}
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
                if !self.busy {
                    return (self.restore(path), Outcome::Stay);
                }
            }
            VaultMessage::Copy(s) => return (iced::clipboard::write(s), Outcome::Stay),
            VaultMessage::Cancel => {
                self.error = None;
                self.mode = Mode::Overview;
            }
            VaultMessage::Close => return (Task::none(), Outcome::Close),
        }
        (Task::none(), Outcome::Stay)
    }

    pub fn view(&self) -> Element<'_, VaultMessage> {
        let mut body = column![row![
            text(self.name.as_str()).size(24).width(Fill),
            button("Done").on_press(VaultMessage::Close),
        ]
        .align_y(iced::Center)]
        .spacing(12)
        .max_width(620);
        if let Some(e) = &self.error {
            body = body.push(text(e.as_str()));
        }
        if let Some(d) = &self.done {
            body = body.push(text(d.as_str()));
        }
        fn field<'a>(
            placeholder: &'static str,
            value: &'a str,
            which: Which,
            secure: bool,
        ) -> iced::widget::TextInput<'a, VaultMessage> {
            text_input(placeholder, value)
                .secure(secure)
                .on_input(move |s| VaultMessage::Field(which, s))
                .on_submit(VaultMessage::Submit)
        }
        let actions = |label: &'static str, danger: bool| {
            let go = button(if self.busy { "Working…" } else { label })
                .on_press_maybe((!self.busy).then_some(VaultMessage::Submit));
            row![
                button("Cancel")
                    .style(button::secondary)
                    .on_press(VaultMessage::Cancel),
                if danger { go.style(button::danger) } else { go },
            ]
            .spacing(12)
        };
        body = match &self.mode {
            Mode::Overview => body.push(self.overview()),
            Mode::Rename(name) => body.push(
                column![
                    text("Rename").size(18),
                    field("Name", name, Which::First, false),
                    actions("Rename", false)
                ]
                .spacing(10),
            ),
            Mode::ChangePassphrase { old, new, confirm } => body.push(
                column![
                    text("Change the Passphrase").size(18),
                    field("Current passphrase", old, Which::First, true),
                    field("New passphrase", new, Which::Second, true),
                    field("Confirm the new passphrase", confirm, Which::Third, true),
                    actions("Change", false)
                ]
                .spacing(10),
            ),
            Mode::NewRecoveryKey { passphrase } => body.push(
                column![
                    text("New Recovery Key").size(18),
                    text("The current Recovery Key stops working. Enter the passphrase to go on."),
                    field("Passphrase", passphrase, Which::First, true),
                    actions("Make a New Key", false)
                ]
                .spacing(10),
            ),
            Mode::ResetPassphrase { code, new, confirm } => body.push(
                column![
                    text("Reset the Passphrase").size(18),
                    text("Forgot it? The Recovery Key sets a new one."),
                    field("Recovery Key", code, Which::First, false),
                    field("New passphrase", new, Which::Second, true),
                    field("Confirm the new passphrase", confirm, Which::Third, true),
                    actions("Reset", false)
                ]
                .spacing(10),
            ),
            Mode::ShowRecoveryKey(code) => body.push(
                column![
                    text("Your New Recovery Key").size(18),
                    text(
                        "Write it down or save it in a password manager now. It won't be shown \
                         again."
                    ),
                    text(code.as_str()).font(Font::MONOSPACE).size(18),
                    row![
                        button("Copy")
                            .style(button::secondary)
                            .on_press(VaultMessage::Copy(code.clone())),
                        button("I've Saved It").on_press(VaultMessage::Cancel),
                    ]
                    .spacing(12),
                ]
                .spacing(10),
            ),
            Mode::Export { path, passphrase } => {
                let needs = self.core.backup_needs_passphrase().unwrap_or(false);
                let mut c = column![
                    text("Save a Backup").size(18),
                    text(
                        "A backup is the whole vault, still encrypted. It opens with this vault's \
                         passphrase or Recovery Key."
                    ),
                    field("File", path, Which::First, false),
                ]
                .spacing(10);
                if needs {
                    c = c.push(text(
                        "This vault opens with your server account, so its backup gets a \
                         passphrase and Recovery Key of its own.",
                    ));
                    c = c.push(field("Backup passphrase", passphrase, Which::Second, true));
                }
                body.push(c.push(actions("Save", false)))
            }
            Mode::Restore { path } => body.push(
                column![
                    text("Restore from a Backup").size(18),
                    text(
                        "Replaces everything in this vault with the backup. A snapshot of it is \
                         kept first. The vault then locks: unlock it with the backup's passphrase."
                    ),
                    field("Backup file", path, Which::First, false),
                    actions("Replace with Backup", true)
                ]
                .spacing(10),
            ),
            Mode::Remove { delete_data } => body.push(
                column![
                    text(format!("Remove {}?", self.name)).size(18),
                    text("It leaves Halo's list. Open sessions to its computers end."),
                    checkbox(*delete_data)
                        .label("Also delete its data from this computer (it can't be undone)")
                        .on_toggle(VaultMessage::DeleteData),
                    actions("Remove", true)
                ]
                .spacing(10),
            ),
        };
        // Room for the scrollbar, which draws over the content.
        scrollable(body.padding(iced::padding::right(16))).into()
    }

    fn overview(&self) -> Element<'_, VaultMessage> {
        let kind = match &self.kind {
            VaultKind::Local => "Kept on this computer.".to_owned(),
            VaultKind::Icloud => "An iCloud vault: it doesn't sync on Linux.".into(),
            VaultKind::Server { url, .. } => format!("Synced with {url}."),
        };
        let unlocked = self.unlocked();
        let link = |label: &'static str, section: Section, enabled: bool| {
            button(text(label).size(14))
                .style(button::secondary)
                .on_press_maybe(enabled.then_some(VaultMessage::Show(section)))
        };
        let mut c = column![
            text(kind),
            row![
                // A shared vault's settings are a Manager's to change.
                link(
                    "Rename",
                    Section::Rename,
                    unlocked && self.core.access().is_none_or(|a| a.can_manage),
                ),
                link("Change Passphrase", Section::ChangePassphrase, unlocked),
                link("New Recovery Key", Section::NewRecoveryKey, unlocked),
                link("Forgot Passphrase", Section::ResetPassphrase, unlocked),
            ]
            .spacing(8)
            .wrap()
            .vertical_spacing(8),
        ]
        .spacing(12);
        if !unlocked {
            c = c.push(text("Unlock the vault to change it or back it up.").size(13));
        }
        c = c
            .push(rule::horizontal(1))
            .push(text("Backups").size(18))
            .push(
                row![
                    link("Save a Backup…", Section::Export, unlocked),
                    link("Restore from a Backup…", Section::Restore, true),
                ]
                .spacing(8)
                .wrap()
                .vertical_spacing(8),
            );
        if !self.snapshots.is_empty() {
            c = c.push(text("Snapshots Halo kept on this computer").size(13));
            for s in &self.snapshots {
                let label = if s.pre_restore {
                    format!("{} (before a restore)", when(s.taken_at_ms))
                } else {
                    when(s.taken_at_ms)
                };
                c = c.push(
                    row![
                        text(label).width(Fill),
                        button(text("Restore").size(13))
                            .style(button::text)
                            .on_press_maybe(
                                (!self.busy).then(|| VaultMessage::RestoreSnapshot(s.path.clone()))
                            ),
                    ]
                    .align_y(iced::Center),
                );
            }
        }
        c.push(rule::horizontal(1))
            .push(
                button("Remove Vault…")
                    .style(button::danger)
                    .on_press(VaultMessage::Show(Section::Remove)),
            )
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
        assert!(backup_name("Home/Work").starts_with("Home-Work Backup "));
        assert!(backup_name("..").starts_with("Vault Backup "));
        assert!(backup_name("Home").ends_with(".halobackup"));
        assert_eq!(chrono_day().len(), 10);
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

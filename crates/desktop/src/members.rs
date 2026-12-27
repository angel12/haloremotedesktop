//! A shared server vault's Members page (the Mac app's MembersSheet): who has the
//! vault and how; Managers add, change and remove people and directory group
//! rules; admin recovery for the vault and members waiting to be re-added; the
//! vault's history; the sign-ins saved for me; and leaving.
//!
//! Every `VaultMembers` call but `my_fingerprint` and `mark_verified` blocks on
//! the network, so each runs on a worker thread. One `VaultMembers` serves the
//! whole page: a re-add acts on what its `pending_recovers` showed.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use halo_ffi::{
    CredentialChoice, CredentialScope, DirectoryGroupInfo, ErrorKind, FingerprintInfo,
    GroupRuleInfo, HaloCore, HaloError, HistoryItem, KeyTrust, MemberInfo, MemberRole, MembersInfo,
    PendingRecoverInfo, SavedSignIn, ServerAccount, UserCandidate, VaultMembers, VaultRecovery,
    VaultRecoveryState,
};
use iced::widget::{button, column, container, pick_list, qr_code, row, space, text, Column};
use iced::{border, Element, Fill, Task, Theme};

use crate::dates::{day, stamp};
use crate::recovery::{danger_link, mono, warning_row};
use crate::server::Event;
use crate::ui::{self, Icon};
use crate::worker::blocking;

const TURN_OFF_RECOVERY: &str = "Admins won't be able to recover this vault. Keys will rotate.";
const RECOVERY_NEVER_ON: &str = "Recovery was never turned on for this vault.";
const TRUST_LINE: &str = "Halo trusts this server to say who is in each group.";
const HAND_EDIT_WARNING: &str = "Editing by hand stops their groups from managing them.";

/// The search boxes wait this long after the last key.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// A shared `VaultMembers`, so a message can carry it.
#[derive(Clone)]
pub struct Handle(Arc<VaultMembers>);

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VaultMembers")
    }
}

/// A credential in a drop-down.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice(CredentialChoice);

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.name)
    }
}

/// Which call a result belongs to.
#[derive(Debug, Clone)]
pub enum Change {
    Add,
    Edit,
    Remove,
    Leave,
    Readd(String),
    RemoveInstead(String),
    AddRule,
    RemoveRule,
    Recovery(bool),
    TrustKey,
    Sharing,
}

#[derive(Debug, Clone)]
pub enum MembersMessage {
    Opened(Result<Handle, HaloError>),
    Loaded(u64, Result<MembersInfo, HaloError>),
    RulesLoaded(u32, Result<Vec<GroupRuleInfo>, HaloError>),
    RecoveryLoaded(Result<VaultRecovery, HaloError>),
    PendingLoaded(u32, Result<Vec<PendingRecoverInfo>, HaloError>),
    CredentialsLoaded(Result<Vec<CredentialChoice>, HaloError>),
    Changed(Change, Result<(), HaloError>),
    Close,
    Back,
    /// The primary button of the open form or confirmation.
    Confirm,
    // Members.
    StartAdd,
    StartEdit(String),
    StartVerify(String),
    StartRemove(String),
    Query(String),
    SearchDue(u32),
    Searched(u32, Result<Vec<UserCandidate>, HaloError>),
    Pick(String),
    VerifyCandidate,
    MarkVerified,
    SetRole(MemberRole),
    SetScope(ScopeKind),
    ToggleCredential(String, bool),
    // Directory groups.
    StartAddRule,
    GroupQuery(String),
    GroupSearchDue(u32),
    GroupsSearched(u32, Result<Vec<DirectoryGroupInfo>, HaloError>),
    PickGroup(String),
    StartRemoveRule(String),
    // Waiting for you.
    Readd(String),
    NotNow(String),
    StartRemoveInstead(String),
    // Recovery.
    ToggleRecovery(bool),
    StartTrust,
    // History.
    ToggleHistory,
    HistoryLoaded(u64, Result<Vec<HistoryItem>, HaloError>),
    // Credential sharing.
    PickCredential(String),
    SharingLoaded(String, Result<Vec<String>, HaloError>),
    ToggleShare(String, bool),
    SaveSharing,
    // Saved sign-ins and leaving.
    DeleteSaved(String),
    StartLeave,
}

pub enum Outcome {
    Stay,
    Close,
    /// The vault's members or this user's access may have changed: the app
    /// reloads the vault's access and lists.
    AccessChanged,
    /// The server's new recovery key was trusted: the app forgets the
    /// fingerprint it was keeping for this vault.
    RecoveryKeyTrusted,
    /// This user left the vault.
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    All,
    None,
    Selected,
}

/// Role and credentials as picked in the add and change forms.
#[derive(Debug, Clone, PartialEq)]
struct Draft {
    role: MemberRole,
    kind: ScopeKind,
    selected: BTreeSet<String>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            role: MemberRole::Viewer,
            kind: ScopeKind::None,
            selected: BTreeSet::new(),
        }
    }
}

impl Draft {
    fn of(role: MemberRole, scope: &CredentialScope) -> Self {
        let (kind, selected) = match scope {
            CredentialScope::All => (ScopeKind::All, BTreeSet::new()),
            CredentialScope::None => (ScopeKind::None, BTreeSet::new()),
            CredentialScope::Selected { credential_ids } => (
                ScopeKind::Selected,
                credential_ids.iter().cloned().collect(),
            ),
        };
        Self {
            role,
            kind: if role == MemberRole::Manager {
                ScopeKind::All
            } else {
                kind
            },
            selected,
        }
    }

    /// A Manager always has every credential.
    fn scope_shown(&self) -> bool {
        self.role != MemberRole::Manager
    }

    fn scope(&self) -> CredentialScope {
        if self.role == MemberRole::Manager {
            return CredentialScope::All;
        }
        match self.kind {
            ScopeKind::All => CredentialScope::All,
            ScopeKind::None => CredentialScope::None,
            ScopeKind::Selected => CredentialScope::Selected {
                credential_ids: self.selected.iter().cloned().collect(),
            },
        }
    }

    /// Selected with nothing ticked would be none: ask for a pick instead.
    fn complete(&self) -> bool {
        self.role == MemberRole::Manager
            || self.kind != ScopeKind::Selected
            || !self.selected.is_empty()
    }
}

#[derive(Default)]
struct AddForm {
    query: String,
    seq: u32,
    searching: bool,
    search_error: Option<String>,
    results: Vec<UserCandidate>,
    picked: Option<UserCandidate>,
    draft: Draft,
}

struct EditForm {
    user_id: String,
    username: String,
    /// The member's groups manage them: ask before changing them by hand.
    via_groups: bool,
    asking: bool,
    draft: Draft,
}

#[derive(Default)]
struct RuleForm {
    query: String,
    seq: u32,
    searching: bool,
    search_error: Option<String>,
    results: Vec<DirectoryGroupInfo>,
    picked: Option<DirectoryGroupInfo>,
    draft: Draft,
}

struct VerifyForm {
    user_id: String,
    username: String,
    mine: FingerprintInfo,
    theirs: FingerprintInfo,
    my_qr: Option<qr_code::Data>,
    their_qr: Option<qr_code::Data>,
    /// The Add Member form this came from.
    back: Option<Box<AddForm>>,
}

enum Mode {
    List,
    Add(Box<AddForm>),
    Edit(EditForm),
    Verify(Box<VerifyForm>),
    ConfirmRemove(MemberInfo),
    ConfirmRemoveInstead(PendingRecoverInfo),
    AddRule(Box<RuleForm>),
    ConfirmRemoveRule(GroupRuleInfo),
    ConfirmTurnOff,
    ConfirmTrust(String),
    ConfirmLeave,
}

enum HistoryState {
    Hidden,
    Loading,
    Shown(Vec<HistoryItem>),
}

/// The credential picked in "Sharing" and who holds it.
struct Sharing {
    credential: String,
    /// Not known until `credential_sharing` answers.
    loaded: bool,
    original: BTreeSet<String>,
    ticked: BTreeSet<String>,
}

pub struct MembersPane {
    /// The vault's registry entry id.
    pub vault: String,
    name: String,
    core: Arc<HaloCore>,
    members: Option<Handle>,
    mode: Mode,
    /// Something is being saved: the buttons wait.
    busy: bool,
    loaded: bool,
    /// The first member list arrived: ask what only Managers can.
    first_list: bool,
    info: Option<MembersInfo>,
    rules: Vec<GroupRuleInfo>,
    rules_loaded: bool,
    rules_gen: u32,
    /// `rules_error` came from an add or remove, which a reload mustn't hide.
    rules_error_from_change: bool,
    recovery: Option<VaultRecovery>,
    pending: Vec<PendingRecoverInfo>,
    pending_gen: u32,
    postponed: HashSet<String>,
    changed_key: Option<String>,
    credentials: Vec<CredentialChoice>,
    sharing: Option<Sharing>,
    history: HistoryState,
    history_gen: u64,
    list_gen: u64,
    saved: Vec<SavedSignIn>,
    /// Staged `(done, total)` of a key rotation this device runs.
    rotation: Option<(u32, u32)>,
    /// People the group rules admit that this device still has to add.
    grants: u32,
    error: Option<String>,
    rules_error: Option<String>,
    recovery_error: Option<String>,
}

impl MembersPane {
    /// `changed_recovery_key`: the fingerprint from the last
    /// `Event::RecoveryKeyChanged` for this vault, if one is waiting.
    pub fn open(
        vault: String,
        name: String,
        account: Arc<ServerAccount>,
        core: Arc<HaloCore>,
        changed_recovery_key: Option<String>,
    ) -> (Self, Task<MembersMessage>) {
        let saved = core.saved_sign_ins().unwrap_or_default();
        let entry = vault.clone();
        let task = Task::perform(blocking(move || account.vault_members(entry)), |r| {
            MembersMessage::Opened(r.map(Handle))
        });
        (
            Self {
                vault,
                name,
                core,
                members: None,
                mode: Mode::List,
                busy: false,
                loaded: false,
                first_list: true,
                info: None,
                rules: Vec::new(),
                rules_loaded: false,
                rules_gen: 0,
                rules_error_from_change: false,
                recovery: None,
                pending: Vec::new(),
                pending_gen: 0,
                postponed: HashSet::new(),
                changed_key: changed_recovery_key,
                credentials: Vec::new(),
                sharing: None,
                history: HistoryState::Hidden,
                history_gen: 0,
                list_gen: 0,
                saved,
                rotation: None,
                grants: 0,
                error: None,
                rules_error: None,
                recovery_error: None,
            },
            task,
        )
    }

    pub fn event(&mut self, event: &Event) -> Task<MembersMessage> {
        match event {
            Event::MembersChanged(v) if *v == self.vault => self.reload_all(),
            Event::PendingRecovers(v) if *v == self.vault => {
                Task::batch([self.load_pending(), self.load_list()])
            }
            Event::GroupGrants { vault, adding } if *vault == self.vault => {
                self.grants = *adding;
                if *adding == 0 {
                    Task::batch([self.load_list(), self.load_rules()])
                } else {
                    Task::none()
                }
            }
            Event::Rotation { vault, done, total } if *vault == self.vault => {
                self.rotation = Some((*done, *total));
                Task::none()
            }
            Event::RecoveryKeyChanged { vault, fingerprint } if *vault == self.vault => {
                self.changed_key = Some(fingerprint.clone());
                Task::none()
            }
            _ => Task::none(),
        }
    }

    // --- loading ------------------------------------------------------------------

    /// Runs `f` on a worker thread with this page's `VaultMembers`.
    fn run<T, F, M>(&self, f: F, then: M) -> Task<MembersMessage>
    where
        T: Send + 'static,
        F: FnOnce(&VaultMembers) -> Result<T, HaloError> + Send + 'static,
        M: Fn(Result<T, HaloError>) -> MembersMessage + Send + 'static,
    {
        let Some(handle) = &self.members else {
            return Task::none();
        };
        let members = handle.0.clone();
        Task::perform(blocking(move || f(&members)), then)
    }

    fn is_manager(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|i| i.my_role == MemberRole::Manager)
    }

    fn load_list(&mut self) -> Task<MembersMessage> {
        self.list_gen += 1;
        let generation = self.list_gen;
        self.run(|m| m.list(), move |r| MembersMessage::Loaded(generation, r))
    }

    fn load_rules(&mut self) -> Task<MembersMessage> {
        self.rules_gen += 1;
        let gen = self.rules_gen;
        self.run(|m| m.rules(), move |r| MembersMessage::RulesLoaded(gen, r))
    }

    fn load_recovery(&self) -> Task<MembersMessage> {
        self.run(|m| m.recovery(), MembersMessage::RecoveryLoaded)
    }

    /// Managers only: anyone else is refused.
    fn load_pending(&mut self) -> Task<MembersMessage> {
        if !self.is_manager() {
            self.pending.clear();
            return Task::none();
        }
        self.pending_gen += 1;
        let gen = self.pending_gen;
        self.run(
            |m| m.pending_recovers(),
            move |r| MembersMessage::PendingLoaded(gen, r),
        )
    }

    fn load_credentials(&self) -> Task<MembersMessage> {
        if !self.is_manager() {
            return Task::none();
        }
        self.run(|m| m.credentials(), MembersMessage::CredentialsLoaded)
    }

    fn load_history(&mut self) -> Task<MembersMessage> {
        self.history_gen += 1;
        let generation = self.history_gen;
        self.run(
            |m| m.history(),
            move |r| MembersMessage::HistoryLoaded(generation, r),
        )
    }

    fn reload_all(&mut self) -> Task<MembersMessage> {
        let mut tasks = vec![
            self.load_list(),
            self.load_rules(),
            self.load_recovery(),
            self.load_pending(),
        ];
        if matches!(self.history, HistoryState::Shown(_)) {
            tasks.push(self.load_history());
        }
        Task::batch(tasks)
    }

    // --- update -------------------------------------------------------------------

    pub fn update(&mut self, message: MembersMessage) -> (Task<MembersMessage>, Outcome) {
        use MembersMessage as M;
        let task = match message {
            M::Close => return (Task::none(), Outcome::Close),
            M::Opened(Ok(handle)) => {
                self.members = Some(handle);
                Task::batch([self.load_list(), self.load_rules(), self.load_recovery()])
            }
            M::Opened(Err(e)) => {
                self.loaded = true;
                self.error = Some(e.to_string());
                Task::none()
            }
            M::Loaded(generation, r) if generation == self.list_gen => self.listed(r),
            M::Loaded(..) => Task::none(),
            M::RulesLoaded(gen, r) => {
                // Only the newest answer counts.
                if gen == self.rules_gen {
                    match r {
                        Ok(rules) => {
                            self.rules = rules;
                            if !self.rules_error_from_change {
                                self.rules_error = None;
                            }
                        }
                        Err(e) => {
                            if !self.rules_error_from_change {
                                self.rules_error = Some(group_message(&e));
                            }
                        }
                    }
                    self.rules_loaded = true;
                }
                Task::none()
            }
            M::RecoveryLoaded(r) => {
                match r {
                    Ok(recovery) => self.recovery = Some(recovery),
                    Err(e) => self.recovery_error = Some(e.to_string()),
                }
                Task::none()
            }
            M::PendingLoaded(gen, r) => {
                if gen == self.pending_gen {
                    match r {
                        Ok(pending) => self.pending = pending,
                        Err(e) => self.recovery_error = Some(e.to_string()),
                    }
                }
                Task::none()
            }
            M::CredentialsLoaded(r) => {
                match r {
                    Ok(list) => self.credentials = list,
                    Err(e) => self.error = Some(e.to_string()),
                }
                Task::none()
            }
            M::Changed(change, r) => return self.changed(change, r),
            M::Back => {
                self.leave_mode();
                Task::none()
            }
            M::StartAdd => {
                self.error = None;
                self.mode = Mode::Add(Box::default());
                self.load_credentials()
            }
            M::StartEdit(id) => {
                let Some(m) = self.member(&id) else {
                    return (Task::none(), Outcome::Stay);
                };
                let form = EditForm {
                    user_id: m.user_id.clone(),
                    username: m.username.clone(),
                    via_groups: !m.via_groups.is_empty(),
                    asking: false,
                    draft: Draft::of(m.role, &m.scope),
                };
                self.error = None;
                self.mode = Mode::Edit(form);
                self.load_credentials()
            }
            M::StartVerify(id) => {
                if let Some(m) = self.member(&id) {
                    let form = self.verify_form(
                        m.user_id.clone(),
                        m.username.clone(),
                        &m.fingerprint,
                        None,
                    );
                    self.error = None;
                    self.mode = Mode::Verify(Box::new(form));
                }
                Task::none()
            }
            M::StartRemove(id) => {
                if let Some(m) = self.member(&id).cloned() {
                    self.error = None;
                    self.mode = Mode::ConfirmRemove(m);
                }
                Task::none()
            }
            M::Query(q) => self.add_query(q),
            M::SearchDue(seq) => match &self.mode {
                Mode::Add(f) if f.seq == seq => {
                    let query = f.query.trim().to_owned();
                    self.run(
                        move |m| m.search_users(query),
                        move |r| MembersMessage::Searched(seq, r),
                    )
                }
                _ => Task::none(),
            },
            M::Searched(seq, r) => {
                if let Mode::Add(f) = &mut self.mode {
                    if f.seq == seq {
                        f.searching = false;
                        match r {
                            Ok(found) => {
                                f.results = found;
                                f.search_error = None;
                            }
                            Err(e) => {
                                f.results.clear();
                                f.search_error = Some(e.to_string());
                            }
                        }
                    }
                }
                Task::none()
            }
            M::Pick(id) => {
                if let Mode::Add(f) = &mut self.mode {
                    if let Some(c) = f.results.iter().find(|c| c.user_id == id) {
                        f.picked = Some(c.clone());
                    }
                }
                self.error = None;
                Task::none()
            }
            M::VerifyCandidate => {
                let Mode::Add(f) = &mut self.mode else {
                    return (Task::none(), Outcome::Stay);
                };
                let Some(c) = f.picked.clone() else {
                    return (Task::none(), Outcome::Stay);
                };
                let Mode::Add(back) = std::mem::replace(&mut self.mode, Mode::List) else {
                    return (Task::none(), Outcome::Stay);
                };
                let form = self.verify_form(c.user_id, c.username, &c.fingerprint, Some(back));
                self.error = None;
                self.mode = Mode::Verify(Box::new(form));
                Task::none()
            }
            M::MarkVerified => return self.mark_verified(),
            M::SetRole(role) => {
                if let Some(d) = self.draft_mut() {
                    d.role = role;
                }
                Task::none()
            }
            M::SetScope(kind) => {
                if let Some(d) = self.draft_mut() {
                    d.kind = kind;
                }
                Task::none()
            }
            M::ToggleCredential(id, on) => {
                if let Some(d) = self.draft_mut() {
                    if on {
                        d.selected.insert(id);
                    } else {
                        d.selected.remove(&id);
                    }
                }
                Task::none()
            }
            M::StartAddRule => {
                self.rules_error = None;
                self.rules_error_from_change = false;
                self.mode = Mode::AddRule(Box::new(RuleForm {
                    searching: true,
                    ..RuleForm::default()
                }));
                // An empty query lists the first groups.
                Task::batch([
                    self.search_groups(0, String::new()),
                    self.load_credentials(),
                ])
            }
            M::GroupQuery(q) => {
                let Mode::AddRule(f) = &mut self.mode else {
                    return (Task::none(), Outcome::Stay);
                };
                f.query = q;
                f.seq += 1;
                f.searching = true;
                let seq = f.seq;
                Task::perform(blocking(|| std::thread::sleep(DEBOUNCE)), move |()| {
                    MembersMessage::GroupSearchDue(seq)
                })
            }
            M::GroupSearchDue(seq) => match &self.mode {
                Mode::AddRule(f) if f.seq == seq => {
                    let query = f.query.trim().to_owned();
                    self.search_groups(seq, query)
                }
                _ => Task::none(),
            },
            M::GroupsSearched(seq, r) => {
                if let Mode::AddRule(f) = &mut self.mode {
                    if f.seq == seq {
                        f.searching = false;
                        match r {
                            Ok(found) => {
                                f.results = found;
                                f.search_error = None;
                            }
                            Err(e) => {
                                f.results.clear();
                                f.search_error = Some(group_message(&e));
                            }
                        }
                    }
                }
                Task::none()
            }
            M::PickGroup(dn) => {
                if let Mode::AddRule(f) = &mut self.mode {
                    if let Some(g) = f.results.iter().find(|g| g.dn == dn) {
                        f.picked = Some(g.clone());
                    }
                }
                Task::none()
            }
            M::StartRemoveRule(id) => {
                if let Some(rule) = self.rules.iter().find(|r| r.rule_id == id).cloned() {
                    self.rules_error = None;
                    self.mode = Mode::ConfirmRemoveRule(rule);
                }
                Task::none()
            }
            M::Readd(id) => {
                if self.busy {
                    return (Task::none(), Outcome::Stay);
                }
                self.dispatch(Change::Readd(id.clone()), Call::Readd(id))
            }
            M::NotNow(id) => {
                self.postponed.insert(id);
                Task::none()
            }
            M::StartRemoveInstead(id) => {
                if let Some(p) = self.pending.iter().find(|p| p.user_id == id).cloned() {
                    self.recovery_error = None;
                    self.mode = Mode::ConfirmRemoveInstead(p);
                }
                Task::none()
            }
            M::ToggleRecovery(on) => {
                if self.busy || !self.is_manager() {
                    return (Task::none(), Outcome::Stay);
                }
                self.recovery_error = None;
                if on {
                    if self.recovery_on() {
                        return (Task::none(), Outcome::Stay);
                    }
                    self.dispatch(Change::Recovery(true), Call::Recovery(true))
                } else {
                    if self.recovery_on() {
                        self.mode = Mode::ConfirmTurnOff;
                    }
                    Task::none()
                }
            }
            M::StartTrust => {
                if let Some(fp) = self.changed_key.clone().filter(|_| self.is_manager()) {
                    self.recovery_error = None;
                    self.mode = Mode::ConfirmTrust(fp);
                }
                Task::none()
            }
            M::ToggleHistory => match self.history {
                HistoryState::Hidden => {
                    self.history = HistoryState::Loading;
                    self.load_history()
                }
                _ => {
                    self.history_gen += 1;
                    self.history = HistoryState::Hidden;
                    Task::none()
                }
            },
            M::HistoryLoaded(generation, _) if generation != self.history_gen => Task::none(),
            M::HistoryLoaded(_, r) => {
                match r {
                    Ok(mut items) => {
                        // Newest first, by position in the log: the time is the signer's claim.
                        items.sort_by_key(|i| std::cmp::Reverse(i.seq));
                        self.history = HistoryState::Shown(items);
                    }
                    Err(e) => {
                        self.history = HistoryState::Hidden;
                        self.error = Some(e.to_string());
                    }
                }
                Task::none()
            }
            M::PickCredential(_) | M::ToggleShare(_, _) if self.busy => {
                return (Task::none(), Outcome::Stay);
            }
            M::PickCredential(id) => {
                self.sharing = Some(Sharing {
                    credential: id.clone(),
                    loaded: false,
                    original: BTreeSet::new(),
                    ticked: BTreeSet::new(),
                });
                let asked = id.clone();
                self.run(
                    move |m| m.credential_sharing(asked),
                    move |r| MembersMessage::SharingLoaded(id.clone(), r),
                )
            }
            M::SharingLoaded(id, r) => {
                let selectable: HashSet<String> = self
                    .selectable()
                    .into_iter()
                    .map(|m| m.user_id.clone())
                    .collect();
                if let Some(s) = self
                    .sharing
                    .as_mut()
                    .filter(|s| !s.loaded && s.credential == id)
                {
                    match r {
                        Ok(holders) => {
                            let held: BTreeSet<String> = holders
                                .into_iter()
                                .filter(|h| selectable.contains(h))
                                .collect();
                            s.original = held.clone();
                            s.ticked = held;
                            s.loaded = true;
                            self.error = None;
                        }
                        Err(e) => {
                            self.sharing = None;
                            self.error = Some(e.to_string());
                        }
                    }
                }
                Task::none()
            }
            M::ToggleShare(user, on) => {
                if let Some(s) = self.sharing.as_mut().filter(|s| s.loaded) {
                    if on {
                        s.ticked.insert(user);
                    } else {
                        s.ticked.remove(&user);
                    }
                }
                Task::none()
            }
            M::SaveSharing => {
                let Some(s) = self
                    .sharing
                    .as_ref()
                    .filter(|s| s.loaded && s.ticked != s.original)
                else {
                    return (Task::none(), Outcome::Stay);
                };
                if self.busy {
                    return (Task::none(), Outcome::Stay);
                }
                let call = Call::Share(s.credential.clone(), s.ticked.iter().cloned().collect());
                self.dispatch(Change::Sharing, call)
            }
            M::DeleteSaved(host) => {
                match self.core.delete_saved_sign_in(host) {
                    Ok(()) => self.error = None,
                    Err(e) => self.error = Some(e.to_string()),
                }
                self.saved = self.core.saved_sign_ins().unwrap_or_default();
                Task::none()
            }
            M::StartLeave => {
                self.error = None;
                self.mode = Mode::ConfirmLeave;
                Task::none()
            }
            M::Confirm => self.confirm(),
        };
        (task, Outcome::Stay)
    }

    fn member(&self, id: &str) -> Option<&MemberInfo> {
        self.info.as_ref()?.members.iter().find(|m| m.user_id == id)
    }

    /// The members whose credentials the sharing section can tick: not
    /// departed, scope Selected.
    fn selectable(&self) -> Vec<&MemberInfo> {
        self.info.as_ref().map_or_else(Vec::new, |i| {
            i.members
                .iter()
                .filter(|m| !m.departed && matches!(m.scope, CredentialScope::Selected { .. }))
                .collect()
        })
    }

    fn recovery_on(&self) -> bool {
        self.recovery
            .as_ref()
            .is_some_and(|r| r.state == VaultRecoveryState::On)
    }

    fn waiting(&self) -> Vec<&PendingRecoverInfo> {
        if !self.is_manager() {
            return Vec::new();
        }
        self.pending
            .iter()
            .filter(|p| !self.postponed.contains(&p.user_id))
            .collect()
    }

    fn draft_mut(&mut self) -> Option<&mut Draft> {
        match &mut self.mode {
            Mode::Add(f) => Some(&mut f.draft),
            Mode::Edit(f) => Some(&mut f.draft),
            Mode::AddRule(f) => Some(&mut f.draft),
            _ => None,
        }
    }

    /// Back from a form or confirmation.
    fn leave_mode(&mut self) {
        let mode = std::mem::replace(&mut self.mode, Mode::List);
        // Verify returns to the Add Member form it came from.
        if let Mode::Verify(form) = mode {
            if let Some(back) = form.back {
                self.mode = Mode::Add(back);
            }
        }
        self.error = None;
    }

    fn verify_form(
        &self,
        user_id: String,
        username: String,
        theirs: &FingerprintInfo,
        back: Option<Box<AddForm>>,
    ) -> VerifyForm {
        let mine = self
            .members
            .as_ref()
            .map(|h| h.0.my_fingerprint())
            .unwrap_or_else(|| FingerprintInfo {
                digits: String::new(),
                qr_payload: String::new(),
            });
        VerifyForm {
            user_id,
            username,
            my_qr: qr_code::Data::new(mine.qr_payload.as_bytes()).ok(),
            their_qr: qr_code::Data::new(theirs.qr_payload.as_bytes()).ok(),
            mine,
            theirs: theirs.clone(),
            back,
        }
    }

    /// Marks the person as compared. `mark_verified` is local, so it runs here.
    fn mark_verified(&mut self) -> (Task<MembersMessage>, Outcome) {
        let (Mode::Verify(form), Some(handle)) = (&self.mode, &self.members) else {
            return (Task::none(), Outcome::Stay);
        };
        let id = form.user_id.clone();
        match handle.0.mark_verified(id.clone(), form.theirs.clone()) {
            Err(e) => {
                self.error = Some(e.to_string());
                // Their key may be another one now: opening the page again
                // must show the current fingerprint.
                (self.load_list(), Outcome::Stay)
            }
            Ok(()) => {
                self.leave_mode();
                // Their key shows as compared in the form and its results.
                if let Mode::Add(f) = &mut self.mode {
                    for c in f.results.iter_mut().chain(f.picked.as_mut()) {
                        if c.user_id == id {
                            c.trust = KeyTrust::Verified;
                        }
                    }
                }
                (self.load_list(), Outcome::Stay)
            }
        }
    }

    fn add_query(&mut self, q: String) -> Task<MembersMessage> {
        let Mode::Add(f) = &mut self.mode else {
            return Task::none();
        };
        f.query = q;
        f.seq += 1;
        if f.query.trim().is_empty() {
            f.results.clear();
            f.searching = false;
            f.search_error = None;
            return Task::none();
        }
        f.searching = true;
        let seq = f.seq;
        Task::perform(blocking(|| std::thread::sleep(DEBOUNCE)), move |()| {
            MembersMessage::SearchDue(seq)
        })
    }

    fn search_groups(&self, seq: u32, query: String) -> Task<MembersMessage> {
        self.run(
            move |m| m.search_groups(query),
            move |r| MembersMessage::GroupsSearched(seq, r),
        )
    }

    fn listed(&mut self, r: Result<MembersInfo, HaloError>) -> Task<MembersMessage> {
        self.loaded = true;
        match r {
            Ok(info) => {
                if !info.rotating {
                    self.rotation = None;
                }
                self.info = Some(info);
                // On the Verify page the line says why the mark was refused.
                if !matches!(self.mode, Mode::Verify(_)) {
                    self.error = None;
                }
                if self.first_list {
                    // Only Managers can ask these.
                    self.first_list = false;
                    return Task::batch([self.load_pending(), self.load_credentials()]);
                }
                if !self.is_manager() {
                    self.pending.clear();
                }
            }
            Err(e) => return self.fail(&e, Slot::Page),
        }
        Task::none()
    }

    /// Sets the page's error line, and brings the waiting list up to date when the
    /// call was refused for someone waiting to be re-added.
    fn fail(&mut self, e: &HaloError, slot: Slot) -> Task<MembersMessage> {
        match slot {
            Slot::Page => self.error = Some(e.to_string()),
            Slot::Rules => {
                self.rules_error = Some(group_message(e));
                self.rules_error_from_change = true;
            }
            Slot::Recovery => self.recovery_error = Some(e.to_string()),
        }
        if waiting_for_readd(e) {
            self.load_pending()
        } else {
            Task::none()
        }
    }

    // --- confirm ------------------------------------------------------------------

    /// The primary button of the open form or confirmation.
    fn confirm(&mut self) -> Task<MembersMessage> {
        if self.busy {
            return Task::none();
        }
        match self.plan() {
            Some((change, call)) => self.dispatch(change, call),
            None => Task::none(),
        }
    }

    /// What the open form or confirmation asks for. Nothing when it needs more
    /// first: a pick, a second confirmation, or a person Halo won't add.
    fn plan(&mut self) -> Option<(Change, Call)> {
        match &mut self.mode {
            Mode::Add(f) => {
                let c = f.picked.as_ref()?;
                if c.trust == KeyTrust::KeyChanged {
                    self.error = Some(format!(
                        "{}'s key changed. Halo won't add them.",
                        c.username
                    ));
                    return None;
                }
                if !f.draft.complete() {
                    return None;
                }
                let call = Call::Add(c.user_id.clone(), f.draft.role, f.draft.scope());
                Some((Change::Add, call))
            }
            Mode::Edit(f) => {
                if !f.draft.complete() {
                    return None;
                }
                if f.via_groups && !f.asking {
                    f.asking = true;
                    return None;
                }
                let call = Call::Edit(f.user_id.clone(), f.draft.role, f.draft.scope());
                Some((Change::Edit, call))
            }
            Mode::ConfirmRemove(m) => Some((Change::Remove, Call::Remove(m.user_id.clone()))),
            Mode::ConfirmRemoveInstead(p) => Some((
                Change::RemoveInstead(p.user_id.clone()),
                Call::RemoveInstead(p.user_id.clone()),
            )),
            Mode::AddRule(f) => {
                let g = f.picked.as_ref().filter(|_| f.draft.complete())?;
                let call =
                    Call::AddRule(g.dn.clone(), g.name.clone(), f.draft.role, f.draft.scope());
                Some((Change::AddRule, call))
            }
            Mode::ConfirmRemoveRule(r) => {
                Some((Change::RemoveRule, Call::RemoveRule(r.rule_id.clone())))
            }
            Mode::ConfirmTurnOff => Some((Change::Recovery(false), Call::Recovery(false))),
            // Exactly the fingerprint that was shown, never one fetched again.
            Mode::ConfirmTrust(fp) => Some((Change::TrustKey, Call::Trust(fp.clone()))),
            Mode::ConfirmLeave => Some((Change::Leave, Call::Leave)),
            Mode::List | Mode::Verify(_) => None,
        }
    }

    /// Starts `call` on a worker thread; its result comes back as `Changed`.
    fn dispatch(&mut self, change: Change, call: Call) -> Task<MembersMessage> {
        self.busy = true;
        match change {
            Change::AddRule | Change::RemoveRule => {
                self.rules_error = None;
                self.rules_error_from_change = false;
            }
            Change::Readd(_)
            | Change::RemoveInstead(_)
            | Change::Recovery(_)
            | Change::TrustKey => {
                self.recovery_error = None;
            }
            _ => self.error = None,
        }
        self.run(
            move |m| execute(m, call),
            move |r| MembersMessage::Changed(change.clone(), r),
        )
    }

    /// A call that changes the vault came back.
    fn changed(
        &mut self,
        change: Change,
        result: Result<(), HaloError>,
    ) -> (Task<MembersMessage>, Outcome) {
        self.busy = false;
        let e = match result {
            Ok(()) => return self.succeeded(change),
            Err(e) => e,
        };
        // Forms stay open to show the error; confirmations close.
        let (slot, stay) = match change {
            Change::Add | Change::Edit => (Slot::Page, true),
            Change::AddRule => (Slot::Rules, true),
            Change::RemoveRule => (Slot::Rules, false),
            Change::Readd(_)
            | Change::RemoveInstead(_)
            | Change::Recovery(_)
            | Change::TrustKey => (Slot::Recovery, false),
            Change::Remove | Change::Leave | Change::Sharing => (Slot::Page, false),
        };
        if !stay {
            self.mode = Mode::List;
        } else if let Mode::Edit(f) = &mut self.mode {
            f.asking = false;
        }
        let task = self.fail(&e, slot);
        // A turn-off of a vault never turned on has its own wording.
        if matches!(change, Change::Recovery(false))
            && e.kind() == ErrorKind::Invalid
            && !waiting_for_readd(&e)
        {
            self.recovery_error = Some(RECOVERY_NEVER_ON.to_owned());
        }
        (task, Outcome::Stay)
    }

    fn succeeded(&mut self, change: Change) -> (Task<MembersMessage>, Outcome) {
        self.mode = Mode::List;
        self.error = None;
        match &change {
            Change::Leave => return (Task::none(), Outcome::Left),
            Change::Readd(id) | Change::RemoveInstead(id) => {
                self.pending.retain(|p| p.user_id != *id);
            }
            Change::AddRule | Change::RemoveRule => {
                self.rules_error = None;
                self.rules_error_from_change = false;
            }
            Change::Sharing => {
                if let Some(s) = &mut self.sharing {
                    s.original = s.ticked.clone();
                }
            }
            Change::TrustKey => self.changed_key = None,
            _ => {}
        }
        if matches!(change, Change::Recovery(_) | Change::TrustKey) {
            self.recovery_error = None;
        }
        let task = self.reload_all();
        let outcome = if matches!(change, Change::TrustKey) {
            Outcome::RecoveryKeyTrusted
        } else {
            Outcome::AccessChanged
        };
        (task, outcome)
    }

    // --- view ---------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, MembersMessage> {
        let mut body = Column::new().spacing(ui::SPACE_M);
        body = match &self.mode {
            Mode::List => {
                body = body.push(
                    column![ui::title("Members"), ui::caption(self.name.as_str())].spacing(2),
                );
                let body = self.list_view(body);
                body.push(
                    row![
                        ui::destructive_button("Leave Vault…", Some(MembersMessage::StartLeave)),
                        ui::dialog_buttons(
                            None,
                            ui::primary_button("Done", Some(MembersMessage::Close)),
                        ),
                    ]
                    .align_y(iced::Center),
                )
            }
            Mode::Add(f) => body.push(self.add_view(f)),
            Mode::Edit(f) => body.push(self.edit_view(f)),
            Mode::Verify(f) => body.push(self.verify_view(f)),
            Mode::ConfirmRemove(m) => body.push(self.confirm_view(
                format!("Remove {}?", m.username),
                &format!(
                    "{} loses access at once. Halo then rotates the vault's keys, so what they \
                     saw stays closed to them from now on.",
                    m.username
                ),
                format!("Remove {}", m.username),
            )),
            Mode::ConfirmRemoveInstead(p) => body.push(self.confirm_view(
                format!("Remove {} instead?", p.username),
                &format!(
                    "{} loses access instead of being re-added. Halo then rotates the vault's keys.",
                    p.username
                ),
                format!("Remove {}", p.username),
            )),
            Mode::AddRule(f) => body.push(self.rule_view(f)),
            Mode::ConfirmRemoveRule(r) => body.push(self.confirm_view(
                format!("Remove the rule for {}?", r.group_name),
                &format!(
                    "People who are only in this vault through {} lose access.",
                    r.group_name
                ),
                "Remove Rule".into(),
            )),
            Mode::ConfirmTurnOff => body.push(self.confirm_view(
                format!("Turn off recovery for {}?", self.name),
                TURN_OFF_RECOVERY,
                "Turn Off".into(),
            )),
            Mode::ConfirmTrust(fp) => body.push(self.confirm_view(
                "Trust the server's new recovery key?".into(),
                &format!("Only if a Recovery admin confirmed this fingerprint with you: {fp}"),
                "Trust New Key".into(),
            )),
            Mode::ConfirmLeave => body.push(self.confirm_view(
                format!("Leave {}?", self.name),
                &format!(
                    "You lose access to {}. A Manager can add you again. The copy on this device \
                     stays until you export or remove it.",
                    self.name
                ),
                "Leave Vault".into(),
            )),
        };
        body.into()
    }

    /// A question with the call it asks about. Only Cancel backs out; the
    /// button is a destructive one except for trusting a key.
    fn confirm_view(&self, title: String, message: &str, go: String) -> Column<'_, MembersMessage> {
        let danger = !go.starts_with("Trust");
        let label = if self.busy {
            "Working…".to_owned()
        } else {
            go
        };
        let mut go =
            ui::push(label).on_press_maybe((!self.busy).then_some(MembersMessage::Confirm));
        go = if danger {
            go.style(ui::destructive_prominent)
        } else {
            go.style(ui::prominent)
        };
        column![
            ui::title(title),
            ui::footnote(message.to_owned()),
            self.error_line(&self.error),
            ui::dialog_buttons(Some(("Cancel", MembersMessage::Back)), go),
        ]
        .spacing(ui::SPACE_M)
    }

    fn error_line<'a>(&self, error: &'a Option<String>) -> Element<'a, MembersMessage> {
        match error {
            Some(e) => ui::error(e.as_str()).into(),
            None => column![].into(),
        }
    }

    fn list_view<'a>(&'a self, mut body: Column<'a, MembersMessage>) -> Column<'a, MembersMessage> {
        body = body.push(self.error_line(&self.error));
        if !self.loaded {
            return body.push(ui::footnote("Checking the member list…"));
        }
        let Some(info) = &self.info else {
            return body;
        };
        let manager = self.is_manager();

        let waiting = self.waiting();
        if !waiting.is_empty() {
            body = body.push(ui::section(
                Some("Waiting for you"),
                waiting.into_iter().map(|p| self.waiting_row(p)).collect(),
                Some(
                    ui::footnote(
                        "An administrator reset these members' keys. Compare the fingerprint \
                         with them before you re-add them.",
                    )
                    .into(),
                ),
            ));
        }

        let mut rows: Vec<Element<'a, MembersMessage>> = Vec::new();
        if self.rotation.is_some() || info.rotating {
            let line = match self.rotation {
                Some((done, total)) if total > 0 => {
                    format!("Rotating the vault's keys: {done} of {total}")
                }
                _ => "Rotating the vault's keys…".to_owned(),
            };
            rows.push(warning_row(line));
        } else if info.rotation_due {
            rows.push(warning_row("Key rotation pending".to_owned()));
        }
        for m in &info.members {
            rows.push(self.member_row(m, manager));
        }
        if manager {
            rows.push(trailing(ui::link_button(
                "Add Member…",
                (!self.busy).then_some(MembersMessage::StartAdd),
            )));
        }
        body = body.push(ui::section(Some("Members"), rows, None));

        if manager || !self.rules.is_empty() || self.rules_error.is_some() {
            body = body.push(self.groups_view(manager));
        }
        body = body.push(self.recovery_view(manager));
        if manager {
            body = body.push(self.sharing_view());
        }
        body = body.push(self.history_view());
        body.push(self.saved_view())
    }

    fn waiting_row<'a>(&'a self, p: &'a PendingRecoverInfo) -> Element<'a, MembersMessage> {
        let approved = match p.approved_by.as_deref().filter(|b| !b.is_empty()) {
            Some(by) => format!("Approved {} by {by}", stamp(p.approved_at)),
            None => format!("Approved {}", stamp(p.approved_at)),
        };
        let go =
            |label: &'static str, message| ui::link_button(label, (!self.busy).then_some(message));
        column![
            row![
                ui::icon(Icon::UserRound, 18.0).style(ui::secondary_text),
                ui::body(format!("{} (keys reset)", p.username)),
            ]
            .spacing(8)
            .align_y(iced::Center),
            mono(format!("New key: {}", p.fingerprint), ui::CALLOUT),
            ui::caption(approved),
            row![
                go("Re-add", MembersMessage::Readd(p.user_id.clone())),
                go("Not now", MembersMessage::NotNow(p.user_id.clone())),
                danger_link(
                    "Remove Instead…",
                    (!self.busy).then(|| MembersMessage::StartRemoveInstead(p.user_id.clone())),
                ),
            ]
            .spacing(12),
        ]
        .spacing(4)
        .into()
    }

    fn member_row<'a>(&'a self, m: &'a MemberInfo, manager: bool) -> Element<'a, MembersMessage> {
        let name = if m.is_me {
            format!("{} (you)", m.username)
        } else {
            m.username.clone()
        };
        let (badge, warn) = badge(m);
        let mut details = column![
            ui::body(name),
            ui::caption(format!(
                "{} · {}",
                role_title(m.role),
                scope_summary(&m.scope)
            )),
        ]
        .spacing(1);
        if !m.via_groups.is_empty() {
            details = details.push(ui::caption(format!("via {}", m.via_groups.join(", "))));
        }
        let top = row![
            ui::icon(Icon::UserRound, 18.0).style(ui::secondary_text),
            details.width(Fill),
            badge_pill(badge, warn),
        ]
        .spacing(8)
        .align_y(iced::Center);
        // What the row offers: comparing is for everyone else, changing for Managers.
        let go =
            |label: &'static str, message| ui::link_button(label, (!self.busy).then_some(message));
        let mut actions = row![].spacing(12);
        let mut any = false;
        if !m.is_me {
            any = true;
            actions = actions.push(go(
                "Verify…",
                MembersMessage::StartVerify(m.user_id.clone()),
            ));
        }
        if manager && !m.departed {
            any = true;
            actions = actions.push(go(
                "Change Role or Access…",
                MembersMessage::StartEdit(m.user_id.clone()),
            ));
        }
        if manager && !m.is_me {
            any = true;
            actions = actions.push(danger_link(
                "Remove…",
                (!self.busy).then(|| MembersMessage::StartRemove(m.user_id.clone())),
            ));
        }
        let mut c = column![top].spacing(4);
        if any {
            c = c.push(container(actions).padding(iced::padding::left(26)));
        }
        c.into()
    }

    fn groups_view(&self, manager: bool) -> Element<'_, MembersMessage> {
        let mut rows: Vec<Element<'_, MembersMessage>> = Vec::new();
        if self.rules_error.is_some() {
            rows.push(self.error_line(&self.rules_error));
        }
        for r in &self.rules {
            let people = if r.matching_users == 1 {
                "1 person".to_owned()
            } else {
                format!("{} people", r.matching_users)
            };
            let mut details = column![
                ui::body(r.group_name.as_str()),
                ui::caption(format!(
                    "{} · {} · {people}",
                    role_title(r.role),
                    scope_summary(&r.scope)
                )),
            ]
            .spacing(1);
            if r.removed_by_admin {
                details = details.push(
                    ui::caption("Removed by an administrator")
                        .style(ui::tone_text(ui::Tone::Attention)),
                );
            }
            let mut line = row![
                ui::icon(Icon::Users, 18.0).style(ui::secondary_text),
                details.width(Fill)
            ]
            .spacing(8)
            .align_y(iced::Center);
            if manager {
                line = line.push(danger_link(
                    "Remove…",
                    (!self.busy).then(|| MembersMessage::StartRemoveRule(r.rule_id.clone())),
                ));
            }
            rows.push(line.into());
        }
        if self.rules.is_empty() && self.rules_loaded && self.rules_error.is_none() {
            rows.push(ui::caption("No group rules.").into());
        }
        if self.grants > 0 {
            rows.push(warning_row(format!(
                "Adding {} {} the group rules admit…",
                self.grants,
                if self.grants == 1 { "person" } else { "people" }
            )));
        }
        if manager {
            rows.push(trailing(ui::link_button(
                "Add Group Rule…",
                (!self.busy).then_some(MembersMessage::StartAddRule),
            )));
        }
        ui::section(
            Some("Directory groups"),
            rows,
            Some(ui::footnote(TRUST_LINE).into()),
        )
    }

    fn recovery_view(&self, manager: bool) -> Element<'_, MembersMessage> {
        let mut rows: Vec<Element<'_, MembersMessage>> = Vec::new();
        if self.recovery_error.is_some() {
            rows.push(self.error_line(&self.recovery_error));
        }
        let status = match &self.recovery {
            Some(_) if self.recovery_on() => "Recoverable by admins",
            Some(_) => "Not recoverable",
            None => "Checking…",
        };
        if manager {
            rows.push(ui::form_row(
                "Admin recovery",
                ui::switch(self.recovery_on()).on_toggle_maybe(
                    (self.recovery.is_some() && !self.busy)
                        .then_some(MembersMessage::ToggleRecovery),
                ),
            ));
        }
        rows.push(ui::form_row("Status", ui::caption(status)));
        if let Some(fp) = self
            .recovery
            .as_ref()
            .filter(|_| self.recovery_on())
            .and_then(|r| r.fingerprint.as_ref())
        {
            rows.push(ui::form_row("Recovery key", mono(fp.as_str(), ui::CALLOUT)));
        }
        if let Some(changed) = self.changed_key.as_ref().filter(|_| manager) {
            rows.push(
                column![
                    warning_row("The server's recovery key changed".to_owned()),
                    ui::caption(
                        "Compare this fingerprint with a Recovery admin before you trust it:"
                    ),
                    mono(changed.as_str(), ui::CALLOUT),
                    ui::link_button(
                        "Trust New Key",
                        (!self.busy).then_some(MembersMessage::StartTrust),
                    ),
                ]
                .spacing(4)
                .into(),
            );
        }
        ui::section(Some("Recovery"), rows, None)
    }

    fn sharing_view(&self) -> Element<'_, MembersMessage> {
        let mut rows: Vec<Element<'_, MembersMessage>> = Vec::new();
        let choices: Vec<Choice> = self.credentials.iter().cloned().map(Choice).collect();
        let picked = self
            .sharing
            .as_ref()
            .and_then(|s| choices.iter().find(|c| c.0.id == s.credential).cloned());
        if self.busy {
            let label = picked.map_or_else(|| "Choose a credential".to_owned(), |c| c.0.name);
            rows.push(ui::form_row("Credential", ui::caption(label)));
        } else {
            rows.push(ui::form_row(
                "Credential",
                pick_list(choices, picked, |c: Choice| {
                    MembersMessage::PickCredential(c.0.id)
                })
                .placeholder("Choose a credential")
                .text_size(ui::BODY)
                .padding([3, 8])
                .style(ui::menu_style),
            ));
        }
        let Some(s) = self.sharing.as_ref().filter(|s| s.loaded) else {
            return ui::section(Some("Credential sharing"), rows, None);
        };
        let live: Vec<&MemberInfo> = self
            .info
            .iter()
            .flat_map(|i| &i.members)
            .filter(|m| !m.departed)
            .collect();
        let mut notes = column![].spacing(4);
        if live.iter().any(|m| m.scope == CredentialScope::All) {
            notes = notes.push(ui::footnote("Members with all credentials always have it."));
        }
        let selectable = self.selectable();
        if selectable.is_empty() {
            notes = notes.push(ui::footnote(
                "No member has Selected credentials. Choose Selected for someone in \
                 Members first.",
            ));
        }
        for m in selectable {
            let id = m.user_id.clone();
            rows.push(ui::form_row(
                m.username.as_str(),
                ui::switch(s.ticked.contains(&m.user_id)).on_toggle_maybe(
                    (!self.busy).then_some(move |on| MembersMessage::ToggleShare(id.clone(), on)),
                ),
            ));
        }
        if !s.original.is_subset(&s.ticked) {
            notes = notes.push(ui::footnote(
                "Taking this credential away from someone rotates the vault's keys.",
            ));
        }
        rows.push(trailing(ui::secondary_button(
            "Save",
            (s.ticked != s.original && !self.busy).then_some(MembersMessage::SaveSharing),
        )));
        ui::section(Some("Credential sharing"), rows, Some(notes.into()))
    }

    fn history_view(&self) -> Element<'_, MembersMessage> {
        let shown = !matches!(self.history, HistoryState::Hidden);
        let mut rows: Vec<Element<'_, MembersMessage>> = vec![ui::form_row(
            "Vault history",
            ui::link_button(
                if shown { "Hide" } else { "Show" },
                Some(MembersMessage::ToggleHistory),
            ),
        )];
        match &self.history {
            HistoryState::Hidden => {}
            HistoryState::Loading => rows.push(ui::caption("Loading…").into()),
            HistoryState::Shown(items) if items.is_empty() => {
                rows.push(ui::caption("No history yet").into());
            }
            HistoryState::Shown(items) => {
                for i in items {
                    rows.push(
                        column![ui::body(i.text.as_str()), ui::caption(stamp(i.time))]
                            .spacing(2)
                            .into(),
                    );
                }
            }
        }
        ui::section(None, rows, None)
    }

    fn saved_view(&self) -> Element<'_, MembersMessage> {
        let mut rows: Vec<Element<'_, MembersMessage>> = Vec::new();
        for s in &self.saved {
            rows.push(
                row![
                    column![
                        ui::body(s.host_name.as_str()),
                        ui::caption(s.username.as_str()),
                    ]
                    .spacing(1)
                    .width(Fill),
                    danger_link(
                        "Delete",
                        Some(MembersMessage::DeleteSaved(s.host_id.clone())),
                    ),
                ]
                .align_y(iced::Center)
                .into(),
            );
        }
        let footer = self
            .saved
            .is_empty()
            .then(|| ui::footnote("None. A sign-in saved for one computer appears here.").into());
        ui::section(Some("My saved sign-ins"), rows, footer)
    }

    /// Role and credential pickers as form rows; `roles` are the roles on offer.
    fn draft_fields<'a>(
        &'a self,
        draft: &'a Draft,
        roles: &[MemberRole],
    ) -> Vec<Element<'a, MembersMessage>> {
        let role_options: Vec<(&'static str, MemberRole)> =
            roles.iter().map(|r| (role_title(*r), *r)).collect();
        let mut rows = vec![ui::form_row(
            "Role",
            segmented(&role_options, Some(draft.role), MembersMessage::SetRole),
        )];
        if !draft.scope_shown() {
            rows.push(ui::caption("A Manager always has access to all credentials.").into());
            return rows;
        }
        rows.push(ui::form_row(
            "Credentials",
            segmented(
                &[
                    ("All", ScopeKind::All),
                    ("None", ScopeKind::None),
                    ("Selected", ScopeKind::Selected),
                ],
                Some(draft.kind),
                MembersMessage::SetScope,
            ),
        ));
        if draft.kind == ScopeKind::Selected {
            if self.credentials.is_empty() {
                rows.push(ui::caption("This vault has no credentials yet.").into());
            }
            for cred in &self.credentials {
                let id = cred.id.clone();
                rows.push(ui::form_row(
                    cred.name.as_str(),
                    ui::switch(draft.selected.contains(&cred.id))
                        .on_toggle(move |on| MembersMessage::ToggleCredential(id.clone(), on)),
                ));
            }
            if draft.selected.is_empty() {
                rows.push(ui::caption("Tick at least one credential, or choose None.").into());
            }
        }
        rows
    }

    fn form_buttons<'a>(&'a self, go: &'a str, enabled: bool) -> Element<'a, MembersMessage> {
        ui::dialog_buttons(
            Some(("Cancel", MembersMessage::Back)),
            ui::primary_button(
                if self.busy { "Working…" } else { go },
                (enabled && !self.busy).then_some(MembersMessage::Confirm),
            ),
        )
    }

    fn add_view<'a>(&'a self, f: &'a AddForm) -> Column<'a, MembersMessage> {
        let mut search: Vec<Element<'a, MembersMessage>> =
            vec![ui::field("Search by username", &f.query)
                .on_input(MembersMessage::Query)
                .into()];
        if f.searching {
            search.push(ui::caption("Searching…").into());
        }
        if let Some(e) = &f.search_error {
            search.push(ui::error(e.as_str()).into());
        }
        let mut c = column![
            ui::title("Add Member"),
            self.error_line(&self.error),
            ui::section(None, search, None),
        ]
        .spacing(ui::SPACE_M);
        if !f.results.is_empty() {
            let mut rows: Vec<Element<'a, MembersMessage>> = Vec::new();
            for r in &f.results {
                let (title, warn) = trust_badge(&r.trust);
                let on = f.picked.as_ref().is_some_and(|p| p.user_id == r.user_id);
                rows.push(
                    button(
                        row![
                            ui::icon(Icon::UserRound, 16.0),
                            ui::body(r.username.as_str()).width(Fill),
                            badge_pill(title, warn),
                        ]
                        .spacing(8)
                        .align_y(iced::Center),
                    )
                    .width(Fill)
                    .padding([3, 6])
                    .style(ui::list_row(on))
                    .on_press(MembersMessage::Pick(r.user_id.clone()))
                    .into(),
                );
            }
            c = c.push(ui::section(Some("Results"), rows, None));
        }
        let Some(p) = &f.picked else {
            return c.push(self.form_buttons("Add", false));
        };
        let (title, _) = trust_badge(&p.trust);
        let mut rows: Vec<Element<'a, MembersMessage>> =
            vec![ui::form_row("Fingerprint", ui::caption(title))];
        match p.trust {
            KeyTrust::KeyChanged => {
                rows.push(
                    ui::error(format!(
                        "{}'s key changed. Halo won't add them.",
                        p.username
                    ))
                    .into(),
                );
            }
            KeyTrust::New => {
                rows.push(
                    ui::caption("Compare fingerprints with them before they read credentials.")
                        .into(),
                );
            }
            _ => {}
        }
        rows.push(trailing(ui::link_button(
            "Verify…",
            Some(MembersMessage::VerifyCandidate),
        )));
        c.push(ui::section(Some(p.username.as_str()), rows, None))
            .push(ui::section(
                None,
                self.draft_fields(
                    &f.draft,
                    &[MemberRole::Viewer, MemberRole::Editor, MemberRole::Manager],
                ),
                None,
            ))
            .push(self.form_buttons("Add", p.trust != KeyTrust::KeyChanged && f.draft.complete()))
    }

    fn edit_view<'a>(&'a self, f: &'a EditForm) -> Column<'a, MembersMessage> {
        let mut c = column![
            ui::title(format!("Change {}", f.username)),
            self.error_line(&self.error),
            ui::section(
                None,
                self.draft_fields(
                    &f.draft,
                    &[MemberRole::Viewer, MemberRole::Editor, MemberRole::Manager],
                ),
                Some(
                    ui::footnote("Taking away a role or credentials rotates the vault's keys.")
                        .into()
                ),
            ),
        ]
        .spacing(ui::SPACE_M);
        if f.asking {
            c = c
                .push(ui::headline(format!("Change {} by hand?", f.username)))
                .push(warning_row(HAND_EDIT_WARNING.to_owned()))
                .push(self.form_buttons("Change by Hand", true));
        } else {
            c = c.push(self.form_buttons("Save", f.draft.complete()));
        }
        c
    }

    fn rule_view<'a>(&'a self, f: &'a RuleForm) -> Column<'a, MembersMessage> {
        let mut search: Vec<Element<'a, MembersMessage>> =
            vec![ui::field("Search by group name", &f.query)
                .on_input(MembersMessage::GroupQuery)
                .into()];
        if f.searching {
            search.push(ui::caption("Searching…").into());
        }
        if let Some(e) = &f.search_error {
            search.push(ui::error(e.as_str()).into());
        }
        let mut c = column![
            ui::title("Add Group Rule"),
            self.error_line(&self.rules_error),
            ui::section(None, search, None),
        ]
        .spacing(ui::SPACE_M);
        if !f.results.is_empty() {
            let mut rows: Vec<Element<'a, MembersMessage>> = Vec::new();
            for g in &f.results {
                let on = f.picked.as_ref().is_some_and(|p| p.dn == g.dn);
                rows.push(
                    button(
                        row![ui::icon(Icon::Users, 16.0), ui::body(g.name.as_str())]
                            .spacing(8)
                            .align_y(iced::Center),
                    )
                    .width(Fill)
                    .padding([3, 6])
                    .style(ui::list_row(on))
                    .on_press(MembersMessage::PickGroup(g.dn.clone()))
                    .into(),
                );
            }
            c = c.push(ui::section(Some("Groups"), rows, None));
        }
        if let Some(p) = &f.picked {
            c = c.push(ui::section(
                Some(p.name.as_str()),
                // A rule never makes a Manager.
                self.draft_fields(&f.draft, &[MemberRole::Viewer, MemberRole::Editor]),
                Some(
                    ui::footnote(
                        "Everyone in the group gets this. A rule never makes a Manager; add \
                         Managers by hand.",
                    )
                    .into(),
                ),
            ));
        }
        c.push(ui::footnote(TRUST_LINE))
            .push(self.form_buttons("Add", f.picked.is_some() && f.draft.complete()))
    }

    fn verify_view<'a>(&'a self, f: &'a VerifyForm) -> Column<'a, MembersMessage> {
        fn fingerprint<'a>(
            title: String,
            info: &'a FingerprintInfo,
            qr: Option<&'a qr_code::Data>,
        ) -> Element<'a, MembersMessage> {
            let mut rows: Vec<Element<'a, MembersMessage>> = vec![
                ui::headline(title).into(),
                mono(info.digits.as_str(), ui::CALLOUT),
            ];
            if let Some(data) = qr {
                rows.push(crate::qr::code(data, 5.0).into());
            }
            ui::section(None, rows, None)
        }
        column![
            ui::title(format!("Verify {}", f.username)),
            self.error_line(&self.error),
            fingerprint("Your fingerprint".into(), &f.mine, f.my_qr.as_ref()),
            fingerprint(
                format!("{}'s fingerprint", f.username),
                &f.theirs,
                f.their_qr.as_ref(),
            ),
            ui::footnote(
                "Read the digits out to each other, or compare the codes, in person or on a \
                 call you trust. Mark them verified only when both match.",
            ),
            ui::dialog_buttons(
                Some(("Close", MembersMessage::Back)),
                ui::primary_button("Mark as Verified", Some(MembersMessage::MarkVerified)),
            ),
        ]
        .spacing(ui::SPACE_M)
    }
}

/// A row's trailing action, right-aligned.
fn trailing<'a>(b: iced::widget::Button<'a, MembersMessage>) -> Element<'a, MembersMessage> {
    row![space::horizontal(), b].into()
}

/// A trust or role badge: red when it needs attention.
fn badge_pill<'a>(label: String, warn: bool) -> Element<'a, MembersMessage> {
    if !warn {
        return ui::pill(label);
    }
    container(
        text(label)
            .size(ui::CAPTION)
            .style(ui::tone_text(ui::Tone::Problem)),
    )
    .padding([1, 6])
    .style(|t: &Theme| container::Style {
        background: Some(
            ui::tone_color(t, ui::Tone::Problem)
                .scale_alpha(0.12)
                .into(),
        ),
        border: border::rounded(999),
        ..container::Style::default()
    })
    .into()
}

/// A macOS-style segmented control.
fn segmented<'a, T: Copy + PartialEq + 'a>(
    options: &[(&'static str, T)],
    selected: Option<T>,
    on: fn(T) -> MembersMessage,
) -> Element<'a, MembersMessage> {
    let mut r = row![].spacing(2);
    for (label, value) in options {
        r = r.push(
            button(text(*label).size(ui::CALLOUT))
                .padding([2, 10])
                .style(ui::segment(selected == Some(*value)))
                .on_press(on(*value)),
        );
    }
    container(r).padding(2).style(ui::group_style).into()
}

/// A call that changes the vault.
#[derive(Debug)]
enum Call {
    Add(String, MemberRole, CredentialScope),
    Edit(String, MemberRole, CredentialScope),
    Remove(String),
    Readd(String),
    RemoveInstead(String),
    AddRule(String, String, MemberRole, CredentialScope),
    RemoveRule(String),
    Recovery(bool),
    Trust(String),
    Share(String, Vec<String>),
    Leave,
}

fn execute(m: &VaultMembers, call: Call) -> Result<(), HaloError> {
    match call {
        Call::Add(id, role, scope) => m.add(id, role, scope),
        Call::Edit(id, role, scope) => m.change(id, role, scope),
        Call::Remove(id) => m.remove(id),
        Call::Readd(id) => m.readd(id),
        Call::RemoveInstead(id) => m.remove_instead(id),
        Call::AddRule(dn, name, role, scope) => m.add_rule(dn, name, role, scope).map(|_| ()),
        Call::RemoveRule(id) => m.remove_rule(id),
        Call::Recovery(on) => m.set_recovery(on),
        Call::Trust(fp) => m.trust_new_recovery_key(fp),
        Call::Share(credential, users) => m.set_credential_sharing(credential, users),
        Call::Leave => m.leave(),
    }
}

/// Where a failed call's message goes.
#[derive(Clone, Copy)]
enum Slot {
    Page,
    Rules,
    Recovery,
}

/// A refusal because a member waits to be re-added: Rust's "`<name>'s keys were
/// reset. Re-add or remove <name> first.`"
fn waiting_for_readd(e: &HaloError) -> bool {
    e.kind() == ErrorKind::Invalid && e.to_string().contains("Re-add or remove ")
}

/// Directory-aware wording for the group calls' errors.
fn group_message(e: &HaloError) -> String {
    match e.kind() {
        ErrorKind::DirectoryUnavailable => {
            "The server can't reach its directory. Try again later.".to_owned()
        }
        ErrorKind::NotAllowed => "Only Managers can change group rules.".to_owned(),
        _ => e.to_string(),
    }
}

fn role_title(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Viewer => "Viewer",
        MemberRole::Editor => "Editor",
        MemberRole::Manager => "Manager",
    }
}

/// "All credentials", "3 credentials" ("1 credential"), "No credentials".
fn scope_summary(scope: &CredentialScope) -> String {
    match scope {
        CredentialScope::All => "All credentials".into(),
        CredentialScope::None => "No credentials".into(),
        CredentialScope::Selected { credential_ids } => match credential_ids.len() {
            0 => "No credentials".into(),
            1 => "1 credential".into(),
            n => format!("{n} credentials"),
        },
    }
}

/// The badge's words, and whether it is a warning (only a changed key is).
fn trust_badge(trust: &KeyTrust) -> (String, bool) {
    match trust {
        KeyTrust::Verified => ("Verified".into(), false),
        KeyTrust::New => ("New".into(), false),
        KeyTrust::KeyChanged => ("Key changed".into(), true),
        KeyTrust::KeysReset { at } => (format!("Keys reset {}", day(*at)), false),
    }
}

/// A departed member shows "Removal pending"; otherwise the key's trust.
fn badge(m: &MemberInfo) -> (String, bool) {
    if m.departed {
        ("Removal pending".into(), false)
    } else {
        trust_badge(&m.trust)
    }
}

#[cfg(test)]
mod tests {
    use halo_ffi::{ServerSignIn, ServerSignInOutcome, VaultRegistry};
    use halo_server_testserver::{next_code, TestHaloServer, PASSWORD, USERNAME};

    use super::*;
    use crate::worker::blocking as off;

    const PASSPHRASE: &str = "a long halo passphrase 2026";

    /// Signs in as `ada`, sets up the key pair and makes a vault; the pane is
    /// open on it, with its first lists loaded.
    async fn open_pane(
        server: &TestHaloServer,
        dir: &std::path::Path,
    ) -> (MembersPane, Arc<ServerAccount>) {
        let registry = VaultRegistry::open(dir.to_string_lossy().into_owned()).unwrap();
        let request = ServerSignIn {
            url: server.url(),
            username: USERNAME.to_owned(),
            password: PASSWORD.to_owned(),
            totp: next_code(&server.state).await,
            device_name: "test".into(),
            platform: "Linux".into(),
        };
        let r = registry.clone();
        let outcome = off(move || r.sign_in_to_server(request)).await.unwrap();
        let ServerSignInOutcome::SignedIn { signed_in } = outcome else {
            panic!("signed in");
        };
        let account = signed_in.account.clone();
        let a = account.clone();
        off(move || a.setup_key_pair(PASSPHRASE.into()))
            .await
            .unwrap();
        let a = account.clone();
        let entry = off(move || a.create_vault("Shared".into())).await.unwrap();
        let core = registry.core(entry.id.clone()).unwrap();
        let (mut pane, _task) = MembersPane::open(
            entry.id.clone(),
            "Shared".into(),
            account.clone(),
            core,
            None,
        );
        let a = account.clone();
        let id = entry.id.clone();
        let opened = off(move || a.vault_members(id)).await;
        let _ = pane.update(MembersMessage::Opened(opened.map(Handle)));
        std::mem::forget(registry);
        (pane, account)
    }

    /// Runs a `VaultMembers` call as the page's tasks do.
    async fn call<T: Send + 'static>(
        pane: &MembersPane,
        f: impl FnOnce(&VaultMembers) -> T + Send + 'static,
    ) -> T {
        let members = pane.members.as_ref().unwrap().0.clone();
        off(move || f(&members)).await
    }

    async fn reload(pane: &mut MembersPane) {
        let info = call(pane, |m| m.list()).await;
        let _ = pane.update(MembersMessage::Loaded(pane.list_gen, info));
    }

    fn member<'a>(pane: &'a MembersPane, name: &str) -> Option<&'a MemberInfo> {
        pane.info
            .as_ref()?
            .members
            .iter()
            .find(|m| m.username == name)
    }

    /// Searches for `name` in the open Add Member form and picks them.
    async fn find_and_pick(pane: &mut MembersPane, name: &str) -> UserCandidate {
        let _ = pane.update(MembersMessage::Query(name.into()));
        let Mode::Add(f) = &pane.mode else {
            panic!("the add form");
        };
        let (seq, query) = (f.seq, f.query.clone());
        let found = call(pane, move |m| m.search_users(query)).await;
        let _ = pane.update(MembersMessage::Searched(seq, found));
        let Mode::Add(f) = &pane.mode else {
            panic!("the add form");
        };
        let c = f
            .results
            .iter()
            .find(|c| c.username == name)
            .unwrap_or_else(|| panic!("{name} found: {:?}", f.results))
            .clone();
        let _ = pane.update(MembersMessage::Pick(c.user_id.clone()));
        c
    }

    /// Runs the confirmed call of the open form here and hands its result to the
    /// page (`update(Confirm)` would start it on a thread nobody waits for).
    async fn confirm(pane: &mut MembersPane) -> Outcome {
        let (change, planned) = pane.plan().expect("the form has a call to make");
        let result = call(pane, move |m| execute(m, planned)).await;
        pane.update(MembersMessage::Changed(change, result)).1
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sharing_save_freezes_the_submitted_credential_and_holders() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, _account) = open_pane(&server, dir.path()).await;
        // Drive the completion ourselves without launching a worker.
        pane.members = None;
        use MembersMessage as M;
        let _ = pane.update(M::PickCredential("db".into()));
        let _ = pane.update(M::SharingLoaded("db".into(), Ok(vec![])));
        let _ = pane.update(M::ToggleShare("cy".into(), true));
        let _ = pane.update(M::SaveSharing);
        assert!(pane.busy);
        let _ = pane.update(M::ToggleShare("cy".into(), false));
        let _ = pane.update(M::PickCredential("other".into()));
        let _ = pane.update(M::SharingLoaded("db".into(), Ok(vec![])));
        let _ = pane.update(M::Changed(Change::Sharing, Ok(())));
        let sharing = pane.sharing.as_ref().unwrap();
        assert_eq!(sharing.credential, "db");
        assert_eq!(sharing.original, BTreeSet::from(["cy".to_owned()]));
        assert_eq!(sharing.ticked, sharing.original);
        let _ = pane.update(M::ToggleShare("cy".into(), false));
        assert!(pane.sharing.as_ref().unwrap().ticked.is_empty());
    }

    /// A Viewer on another computer gets the vault read-only: no editing in
    /// the details, and Save for me where a sign-in can't be saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_on_another_computer_can_look_but_not_change() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, account) = open_pane(&server, dir.path()).await;
        let host = pane
            .core
            .create_host(
                None,
                "web".into(),
                "web.example.com".into(),
                vec![halo_ffi::ProtocolTag::Ssh],
                halo_ffi::Position::End,
            )
            .unwrap();
        assert!(pane
            .core
            .access()
            .is_some_and(|a| a.can_edit && a.can_manage));

        // ada adds bea as a Viewer with no credentials.
        let _ = pane.update(MembersMessage::StartAdd);
        find_and_pick(&mut pane, "bea").await;
        let _ = pane.update(MembersMessage::SetRole(MemberRole::Viewer));
        let _ = pane.update(MembersMessage::SetScope(ScopeKind::None));
        assert!(matches!(confirm(&mut pane).await, Outcome::AccessChanged));
        account.sync_now();

        // bea, on her own computer: the vault is there to add, and opens read-only.
        let bea_dir = tempfile::tempdir().unwrap();
        let registry = VaultRegistry::open(bea_dir.path().to_string_lossy().into_owned()).unwrap();
        let request = ServerSignIn {
            url: server.url(),
            username: halo_server_testserver::BEA.to_owned(),
            password: PASSWORD.to_owned(),
            totp: halo_server_testserver::next_code_for(&server.state, "bea")
                .await
                .unwrap(),
            device_name: "bea's laptop".into(),
            platform: "Linux".into(),
        };
        let r = registry.clone();
        let ServerSignInOutcome::SignedIn { signed_in } =
            off(move || r.sign_in_to_server(request)).await.unwrap()
        else {
            panic!("bea signed in");
        };
        let bea = signed_in.account.clone();
        let b = bea.clone();
        off(move || b.unlock_key_pair(halo_server_testserver::PASSPHRASE.into()))
            .await
            .unwrap();
        let b = bea.clone();
        let vaults = off(move || b.list_vaults()).await.unwrap();
        let shared = vaults
            .iter()
            .find(|v| v.shared_by.as_deref() == Some("ada"))
            .unwrap_or_else(|| panic!("ada's vault is offered to bea: {vaults:?}"))
            .vault_id
            .clone();
        let b = bea.clone();
        let entry = off(move || b.attach_vault(shared)).await.unwrap();
        let core = registry.core(entry.id.clone()).unwrap();
        let access = core.access().expect("a shared vault");
        assert!(!access.can_edit && !access.can_create_credentials && !access.can_manage);

        // The computer's details show, read-only.
        let mut details = None;
        for _ in 0..50 {
            if core.node(host.clone()).is_ok() {
                details = Some(crate::inspector::Inspector::open(
                    entry.id.clone(),
                    host.clone(),
                    core.clone(),
                ));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let details = details.expect("ada's computer synced to bea");
        assert!(details.read_only());
        std::mem::forget(registry);
    }

    #[test]
    fn a_draft_follows_the_role_and_scope() {
        let mut d = Draft::of(MemberRole::Editor, &CredentialScope::None);
        assert!(d.complete());
        d.kind = ScopeKind::Selected;
        assert!(
            !d.complete(),
            "Selected with nothing ticked asks for a pick"
        );
        d.selected.insert("c1".into());
        assert_eq!(
            d.scope(),
            CredentialScope::Selected {
                credential_ids: vec!["c1".into()]
            }
        );
        d.role = MemberRole::Manager;
        assert_eq!(d.scope(), CredentialScope::All);
        assert!(!d.scope_shown());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn add_change_and_remove_a_member_then_read_the_history_and_try_to_leave() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, _account) = open_pane(&server, dir.path()).await;

        // The list: only ada, a Manager, and the page knows it.
        reload(&mut pane).await;
        assert!(pane.loaded && pane.is_manager());
        let ada = member(&pane, "ada").unwrap();
        assert!(ada.is_me && ada.role == MemberRole::Manager);

        // Recovery, rules and waiting members load for a Manager.
        let recovery = call(&pane, |m| m.recovery()).await;
        let _ = pane.update(MembersMessage::RecoveryLoaded(recovery));
        assert!(pane.recovery.is_some());
        let pending = call(&pane, |m| m.pending_recovers()).await;
        let gen = pane.pending_gen;
        let _ = pane.update(MembersMessage::PendingLoaded(gen, pending));
        assert!(pane.waiting().is_empty());

        // Add bea as an Editor with no credentials.
        let _ = pane.update(MembersMessage::StartAdd);
        let bea = find_and_pick(&mut pane, "bea").await;
        let _ = pane.update(MembersMessage::SetRole(MemberRole::Editor));
        let _ = pane.update(MembersMessage::SetScope(ScopeKind::None));
        let outcome = confirm(&mut pane).await;
        assert!(
            matches!(outcome, Outcome::AccessChanged),
            "{:?}",
            pane.error
        );
        assert!(matches!(pane.mode, Mode::List));
        reload(&mut pane).await;
        let b = member(&pane, "bea").unwrap();
        assert_eq!(b.user_id, bea.user_id);
        assert_eq!(b.role, MemberRole::Editor);
        assert_eq!(b.scope, CredentialScope::None);

        // Her badge and row text, and what a Manager can do with her.
        assert_eq!(scope_summary(&b.scope), "No credentials");
        assert_eq!(role_title(b.role), "Editor");

        // The add form can't add her again; the server says so and the form stays.
        let _ = pane.update(MembersMessage::StartAdd);
        find_and_pick(&mut pane, "bea").await;
        let outcome = confirm(&mut pane).await;
        assert!(matches!(outcome, Outcome::Stay));
        assert!(pane.error.is_some() && matches!(pane.mode, Mode::Add(_)));
        let _ = pane.update(MembersMessage::Back);
        assert!(pane.error.is_none() && matches!(pane.mode, Mode::List));

        // Change her to Viewer.
        let _ = pane.update(MembersMessage::StartEdit(bea.user_id.clone()));
        let _ = pane.update(MembersMessage::SetRole(MemberRole::Viewer));
        let outcome = confirm(&mut pane).await;
        assert!(
            matches!(outcome, Outcome::AccessChanged),
            "{:?}",
            pane.error
        );
        reload(&mut pane).await;
        assert_eq!(member(&pane, "bea").unwrap().role, MemberRole::Viewer);

        // Verify shows both fingerprints as digits and QR codes, and marks her verified.
        let _ = pane.update(MembersMessage::StartVerify(bea.user_id.clone()));
        let Mode::Verify(v) = &pane.mode else {
            panic!("the verify page");
        };
        assert!(!v.mine.digits.is_empty() && !v.theirs.digits.is_empty());
        assert!(v.my_qr.is_some() && v.their_qr.is_some());

        // Her key moved while the page showed another one: she isn't marked, and
        // the reason stays through the reload.
        let shown = v.theirs.clone();
        let (prefix, hex) = shown.qr_payload.rsplit_once(':').unwrap();
        let other = format!("{prefix}:{}", "0".repeat(hex.len()));
        let Mode::Verify(v) = &mut pane.mode else {
            unreachable!()
        };
        v.theirs.qr_payload = other;
        let _ = pane.update(MembersMessage::MarkVerified);
        reload(&mut pane).await;
        let refused = pane.error.as_deref().unwrap_or_default();
        assert!(
            refused.contains("changed while you were comparing"),
            "{refused}"
        );
        assert!(matches!(pane.mode, Mode::Verify(_)));
        assert_eq!(member(&pane, "bea").unwrap().trust, KeyTrust::New);
        let _ = pane.update(MembersMessage::Back);
        assert!(pane.error.is_none());

        let _ = pane.update(MembersMessage::StartVerify(bea.user_id.clone()));
        let _ = pane.update(MembersMessage::MarkVerified);
        assert!(pane.error.is_none(), "{:?}", pane.error);
        assert!(matches!(pane.mode, Mode::List));
        reload(&mut pane).await;
        assert_eq!(member(&pane, "bea").unwrap().trust, KeyTrust::Verified);

        // The only Manager can't leave: the error shows and the page stays.
        let _ = pane.update(MembersMessage::StartLeave);
        let outcome = confirm(&mut pane).await;
        assert!(matches!(outcome, Outcome::Stay));
        assert!(pane.error.is_some(), "the last Manager can't leave");
        assert!(matches!(pane.mode, Mode::List));

        // Remove her, through the confirmation.
        let _ = pane.update(MembersMessage::StartRemove(bea.user_id.clone()));
        assert!(matches!(pane.mode, Mode::ConfirmRemove(_)));
        let outcome = confirm(&mut pane).await;
        assert!(
            matches!(outcome, Outcome::AccessChanged),
            "{:?}",
            pane.error
        );
        reload(&mut pane).await;
        assert!(member(&pane, "bea").is_none_or(|m| m.departed));

        // History: newest first, and not empty after those changes.
        let _ = pane.update(MembersMessage::ToggleHistory);
        assert!(matches!(pane.history, HistoryState::Loading));
        let items = call(&pane, |m| m.history()).await;
        let old = pane.history_gen;
        let _ = pane.update(MembersMessage::ToggleHistory);
        let _ = pane.update(MembersMessage::HistoryLoaded(old, Ok(Vec::new())));
        assert!(matches!(pane.history, HistoryState::Hidden));
        let _ = pane.update(MembersMessage::ToggleHistory);
        let _ = pane.update(MembersMessage::HistoryLoaded(old, Ok(Vec::new())));
        assert!(matches!(pane.history, HistoryState::Loading));
        let _ = pane.update(MembersMessage::HistoryLoaded(pane.history_gen, items));
        let HistoryState::Shown(items) = &pane.history else {
            panic!("history shown: {:?}", pane.error);
        };
        assert!(items.len() >= 4, "{items:?}");
        assert!(items.windows(2).all(|w| w[0].seq > w[1].seq));
        assert!(items.iter().any(|i| i.text.contains("bea")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_changed_person_is_refused_before_any_call() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, _account) = open_pane(&server, dir.path()).await;
        reload(&mut pane).await;
        let _ = pane.update(MembersMessage::StartAdd);
        let bea = find_and_pick(&mut pane, "bea").await;
        // As if the pinned key no longer matched.
        let Mode::Add(f) = &mut pane.mode else {
            panic!("the add form");
        };
        f.picked.as_mut().unwrap().trust = KeyTrust::KeyChanged;
        let (task, outcome) = pane.update(MembersMessage::Confirm);
        drop(task);
        assert!(matches!(outcome, Outcome::Stay));
        assert!(!pane.busy, "no call was made");
        assert_eq!(
            pane.error.as_deref(),
            Some(format!("{}'s key changed. Halo won't add them.", bea.username).as_str())
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_rule_is_added_and_removed() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, _account) = open_pane(&server, dir.path()).await;
        reload(&mut pane).await;

        // An empty query lists the first groups.
        let _ = pane.update(MembersMessage::StartAddRule);
        let found = call(&pane, |m| m.search_groups(String::new())).await;
        let _ = pane.update(MembersMessage::GroupsSearched(0, found));
        let Mode::AddRule(f) = &pane.mode else {
            panic!("the rule form");
        };
        assert!(f.search_error.is_none(), "{:?}", f.search_error);
        let ops = f
            .results
            .iter()
            .find(|g| g.name == "halo-ops")
            .unwrap_or_else(|| panic!("halo-ops listed: {:?}", f.results))
            .clone();
        let _ = pane.update(MembersMessage::PickGroup(ops.dn.clone()));
        let _ = pane.update(MembersMessage::SetRole(MemberRole::Viewer));
        let outcome = confirm(&mut pane).await;
        assert!(
            matches!(outcome, Outcome::AccessChanged),
            "{:?}",
            pane.rules_error
        );

        let rules = call(&pane, |m| m.rules()).await;
        let gen = pane.rules_gen;
        let _ = pane.update(MembersMessage::RulesLoaded(gen, rules));
        assert_eq!(pane.rules.len(), 1);
        assert_eq!(pane.rules[0].group_name, "halo-ops");

        let id = pane.rules[0].rule_id.clone();
        let _ = pane.update(MembersMessage::StartRemoveRule(id));
        let outcome = confirm(&mut pane).await;
        assert!(
            matches!(outcome, Outcome::AccessChanged),
            "{:?}",
            pane.rules_error
        );
        let rules = call(&pane, |m| m.rules()).await;
        let gen = pane.rules_gen;
        let _ = pane.update(MembersMessage::RulesLoaded(gen, rules));
        assert!(pane.rules.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn events_for_this_vault_are_tracked() {
        let server = TestHaloServer::start(0).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (mut pane, _account) = open_pane(&server, dir.path()).await;
        let vault = pane.vault.clone();
        let _ = pane.event(&Event::Rotation {
            vault: vault.clone(),
            done: 2,
            total: 5,
        });
        assert_eq!(pane.rotation, Some((2, 5)));
        let _ = pane.event(&Event::GroupGrants {
            vault: vault.clone(),
            adding: 3,
        });
        assert_eq!(pane.grants, 3);
        let _ = pane.event(&Event::RecoveryKeyChanged {
            vault: vault.clone(),
            fingerprint: "11111 22222".into(),
        });
        assert_eq!(pane.changed_key.as_deref(), Some("11111 22222"));
        // Another vault's events are ignored.
        let _ = pane.event(&Event::Rotation {
            vault: "other".into(),
            done: 9,
            total: 9,
        });
        assert_eq!(pane.rotation, Some((2, 5)));
        // Trusting asks first, and only a Manager's page offers it.
        reload(&mut pane).await;
        let _ = pane.update(MembersMessage::StartTrust);
        assert!(matches!(&pane.mode, Mode::ConfirmTrust(fp) if fp == "11111 22222"));
    }
}

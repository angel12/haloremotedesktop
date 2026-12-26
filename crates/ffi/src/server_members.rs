//! Managing a shared vault's members from the app (shared-vault spec §2,
//! §4.4, §6.1, §6.3, §7): who is in the vault, their role and scope, and the
//! fingerprints used to check that the keys belong to the people they name.
//!
//! [`VaultMembers`] is what the Members screen holds. Every call that reads or
//! changes the member list first fetches the vault's signed log and grant and
//! verifies them as opening the vault does ([`ServerAccount::fetch_trust`]:
//! checkpoint, pins, commitments), so what it shows and signs is never just
//! the server's word. The fetch and the storing of its result run under the
//! vault's key lock, and the keys the grant opens to are adopted (a wider
//! grant re-pulls, [`crate::server_rotation::Coverage`]) whichever path sees
//! them first. The members and their keys come from the verified log;
//! the server's `GET /members` only adds usernames and which members are
//! *departed* (an administrator cut them off; a Manager's app signs their
//! `remove` in the next rotation).
//!
//! # Changing members
//!
//! `add`, `change`, `remove`, `leave` and `set_credential_sharing` sign one
//! entry on top of the verified head and post it. A `log_conflict` (another
//! Manager appended first) is retried once from a fresh fetch.
//!
//! - **Add** needs the person's keys: from their pin, which a
//!   [`VaultMembers::search_users`] made, refreshed from the server first. A
//!   pin whose keys changed refuses ([`ErrorKind::KeyChanged`]); nothing is
//!   sealed to them.
//! - **Sealing** comes from the unlocked vault's current keys: the VK always,
//!   the CAK for scope All once it is no longer derived, and each chosen
//!   credential's key for a Selected scope (opened from the credential's own
//!   frame; one the scope already named that was deleted since gets a random
//!   key nobody uses, §6.1). The entry commits to the credential keys.
//! - **Rotations** are [`crate::server_rotation`]'s job. Narrowing a scope and
//!   removing a member only post the entry (the server marks the rotation due)
//!   and then start a rotation in the background; leaving the derived CAK
//!   (§6.3) rotates *before* the first Selected or None member and the change
//!   is made once that rotation is done, so a rotation that fails stops it.
//!
//! # Re-adding after a key reset (spec 2026-11-11 §5.5)
//!
//! When an admin approves a reset of a member's keys and no holder re-grants
//! them (recovery off, or an approval without a recovery key), the server
//! lists them for the vault's Managers (`pending_recovers_changed`). Nothing
//! happens without a Manager: [`VaultMembers::readd`] re-adds exactly the
//! keys [`VaultMembers::pending_recovers`] showed last, once they are still
//! the server's for that person and, when the server serves a signed
//! `key_reset` and this device has a recovery pin, the statement is signed
//! by that key and names the member's keys in the log as old and the new
//! ones as new. It seals the vault's keys for the member's role and scope (a
//! Selected scope: the live credentials, each as the log commits to it),
//! signs `recover` and posts it with the grant; a rotation follows.
//! [`VaultMembers::remove_instead`] removes them instead.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use halo_core_store::{RepoError, VaultKeys};
use halo_core_vault::{
    commit_credential_key, fingerprint, seal_cak, seal_credential_key, seal_vault_key, Fingerprint,
    UserKeyPair, UserPublicKeys, VaultKey, CAK_DERIVED_KEY_ID,
};
use halo_server_api::{
    AppendLogRequest, Blob, ErrorCode, GrantKeys, LeaveRequest, ManagerPendingRecover, PutEscrow,
    SealedCk, UserOut,
};
use halo_vault_log::{
    CkCommitment, EntryBody, LogEntry, LogState, Member, PublicKeys, Role, Scope, SignedKeyReset,
    UnsignedEntry,
};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::HaloCore;
use crate::server_account::{from_client, ServerAccount};
use crate::server_history::HistoryItem;
pub(crate) use crate::server_recovery::to_user as public_of;
use crate::server_recovery::{fingerprint_of, wire_keys};
use crate::server_recovery_vault::VaultRecovery;
use crate::server_trust::{now_secs, Fetched, Pin, PinCheck, PinStore, SetVerified};

// --- Swift-facing types ----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MemberRole {
    Viewer,
    Editor,
    Manager,
}

/// Which credentials a member can read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CredentialScope {
    All,
    None,
    /// Exactly these credentials (ids from `VaultMembers::credentials`).
    Selected {
        credential_ids: Vec<String>,
    },
}

/// What this device knows about a person's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KeyTrust {
    /// Pinned on first sight, not compared in person yet.
    New,
    /// Compared in person or by QR.
    Verified,
    /// The keys differ from the ones pinned: blocking.
    KeyChanged,
    /// The pin moved to keys an admin-approved reset gave this person
    /// (shown "Keys reset *date*"); not compared in person since. `at` is
    /// Unix seconds, as the reset claims.
    KeysReset { at: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FingerprintInfo {
    /// Six groups of five digits, "12345 67890 ...".
    pub digits: String,
    /// What the QR code holds (`halo-fp:<user id>:<hex>`).
    pub qr_payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MemberInfo {
    pub user_id: String,
    pub username: String,
    pub role: MemberRole,
    pub scope: CredentialScope,
    pub trust: KeyTrust,
    pub fingerprint: FingerprintInfo,
    pub is_me: bool,
    /// An administrator cut this member off; their removal is pending.
    pub departed: bool,
    /// The names of the directory groups whose rules keep this membership
    /// (empty for a membership made by hand).
    pub via_groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MembersInfo {
    pub members: Vec<MemberInfo>,
    pub my_role: MemberRole,
    /// The vault's keys need rotating (someone was removed or narrowed): the
    /// server says so, or the verified member list has a removal or a
    /// narrowing after its last rotation.
    pub rotation_due: bool,
    /// This device is rotating the vault's keys now (`rotation_progress` tells
    /// how far it is).
    pub rotating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UserCandidate {
    pub user_id: String,
    pub username: String,
    pub trust: KeyTrust,
    pub fingerprint: FingerprintInfo,
}

/// A member whose keys an admin reset, waiting for a Manager to re-add
/// them (spec 2026-11-11 §5.5).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PendingRecoverInfo {
    pub user_id: String,
    pub username: String,
    /// The new keys' fingerprint (six groups of five digits): compare it
    /// with the one on the person's screen.
    pub fingerprint: String,
    /// When the reset was approved (Unix seconds).
    pub approved_at: i64,
    /// Who approved it; `None` when the server doesn't say.
    pub approved_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CredentialChoice {
    pub id: String,
    pub name: String,
}

pub(crate) fn role_out(role: Role) -> MemberRole {
    match role {
        Role::Viewer => MemberRole::Viewer,
        Role::Editor => MemberRole::Editor,
        Role::Manager => MemberRole::Manager,
    }
}

pub(crate) fn role_in(role: MemberRole) -> Role {
    match role {
        MemberRole::Viewer => Role::Viewer,
        MemberRole::Editor => Role::Editor,
        MemberRole::Manager => Role::Manager,
    }
}

pub(crate) fn scope_out(scope: &Scope) -> CredentialScope {
    match scope {
        Scope::All => CredentialScope::All,
        Scope::None => CredentialScope::None,
        Scope::Selected(ids) => CredentialScope::Selected {
            credential_ids: ids.iter().map(Uuid::to_string).collect(),
        },
    }
}

/// The log's scope for what the app chose: ids parsed, sorted and de-duplicated
/// (the log's canonical form).
pub(crate) fn scope_in(scope: CredentialScope) -> Result<Scope, HaloError> {
    Ok(match scope {
        CredentialScope::All => Scope::All,
        CredentialScope::None => Scope::None,
        CredentialScope::Selected { credential_ids } => {
            let mut ids = credential_ids
                .iter()
                .map(|id| Uuid::parse_str(id).map_err(|_| HaloError::not_found()))
                .collect::<Result<Vec<_>, _>>()?;
            ids.sort();
            ids.dedup();
            Scope::Selected(ids)
        }
    })
}

fn parse_user(id: &str) -> Result<Uuid, HaloError> {
    Uuid::parse_str(id).map_err(|_| HaloError::not_found())
}

fn fingerprint_info(user: Uuid, keys: &UserPublicKeys) -> FingerprintInfo {
    let fp: Fingerprint = fingerprint(keys);
    FingerprintInfo {
        digits: fp.display(),
        qr_payload: fp.qr_payload(user),
    }
}

pub(crate) fn trust_of(pin: Option<&Pin>) -> KeyTrust {
    match pin {
        Some(p) if p.changed.is_some() => KeyTrust::KeyChanged,
        Some(p) if p.verified => KeyTrust::Verified,
        Some(Pin {
            keys_reset_at: Some(at),
            ..
        }) => KeyTrust::KeysReset { at: *at },
        _ => KeyTrust::New,
    }
}

// --- the object ------------------------------------------------------------------

/// The members screen of one server vault. Get it from
/// `ServerAccount.vault_members(entry_id)`; the vault must be unlocked for
/// every call but `my_fingerprint`, `mark_verified`, `verify_qr` and
/// `search_users`. Calls block on the network and verify the vault's log
/// first, so they fail like opening the vault does (`KeyChanged`,
/// `MemberLogMismatch`, `KeysMismatch`, or `ServerUnreachable` offline).
#[derive(uniffi::Object)]
pub struct VaultMembers {
    pub(crate) account: Arc<ServerAccount>,
    pub(crate) core: Arc<HaloCore>,
    pub(crate) entry_id: String,
    pub(crate) vault: Uuid,
    me: UserPublicKeys,
    /// The new keys of each pending recover `pending_recovers` showed last:
    /// a re-add seals only to those.
    shown_recovers: Mutex<HashMap<Uuid, PublicKeys>>,
}

#[uniffi::export]
impl ServerAccount {
    /// The members screen of the server vault `entry_id`. Needs the account's
    /// key pair unlocked.
    pub fn vault_members(&self, entry_id: String) -> Result<Arc<VaultMembers>, HaloError> {
        let registry = self.registry()?;
        if !registry
            .server_entries(&self.account_id())
            .iter()
            .any(|e| e.id == entry_id)
        {
            return Err(HaloError::not_found());
        }
        let core = registry.core(entry_id.clone())?;
        let vault = core.header_vault_id().ok_or_else(HaloError::not_found)?;
        let me = self.keys_copy()?.public();
        Ok(Arc::new(VaultMembers {
            account: self.handle(),
            core,
            entry_id,
            vault,
            me,
            shown_recovers: Mutex::default(),
        }))
    }
}

/// A verified view of the vault to build one change from.
pub(crate) struct Fresh {
    pub(crate) state: LogState,
    /// The verified log `state` was replayed from.
    pub(crate) log: Vec<LogEntry>,
    /// The unlocked vault's keys.
    pub(crate) keys: VaultKeys,
    pub(crate) me: UserKeyPair,
    pub(crate) pins: PinStore,
}

/// Why a rotation is wanted ([`VaultMembers::rotate_vault`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RotationReason {
    /// §6.3: the CAK is still the derived one and the next change gives
    /// someone Selected or None. Must finish *before* that change.
    DerivedCak,
    /// A member's scope was just narrowed (the server set `rotation_due`).
    Narrowed,
    /// A member was just removed (the server set `rotation_due`).
    Removed,
    /// Recovery was just turned off (the server set `rotation_due`): keys a
    /// holder may have kept must open nothing new.
    RecoveryOff,
    /// A member was just given new keys (the server set `rotation_due`).
    Recovered,
}

/// What to post for a change.
pub(crate) enum Posting {
    Append(AppendLogRequest),
    Leave(LeaveRequest),
    /// `PUT /vaults/{v}/escrow`: a `recovery_on` while recovery is on.
    Escrow(PutEscrow),
}

/// An `add` or `change` of one member to make ([`VaultMembers::grant_step`]).
pub(crate) struct Grant {
    pub(crate) user: Uuid,
    /// The keys to seal to: the person's pinned ones for an add, the log's
    /// for a change.
    pub(crate) keys: PublicKeys,
    pub(crate) role: Role,
    pub(crate) scope: Scope,
    /// An `add` (else a `change`).
    pub(crate) adding: bool,
    /// The group rules that fulfil it, strictly ascending; empty when made by hand.
    pub(crate) via_rules: Vec<Uuid>,
}

/// One attempt of a change, built from a fresh, verified vault.
pub(crate) enum Step {
    /// Post this, then ask for the rotation if there is a reason.
    Post(Posting, Option<RotationReason>),
    /// The vault already is as asked.
    Nothing,
    /// Something changed under us (a rotation ran): build again from a fresh fetch.
    Again,
}

pub(crate) fn sign(me: &UserKeyPair, unsigned: UnsignedEntry) -> Result<LogEntry, HaloError> {
    let failed = |e| HaloError::invalid(&format!("Couldn't sign the member list entry: {e}"));
    let message = unsigned.signing_message().map_err(failed)?;
    unsigned.into_signed(me.sign(&message)).map_err(failed)
}

/// Nothing is sealed to a member under other keys than the ones this
/// device pins for them: after a reset the vault's log may still name the
/// replaced keys until a Manager re-adds them (spec 2026-11-11 §5.5), and
/// those open nothing new. `Invalid` "Re-add or remove … first" then (a
/// rotation stays due until that is done). A user with no pin yet passes:
/// verifying the log pins them on first sight.
pub(crate) fn require_sealable(
    pins: &PinStore,
    user: Uuid,
    keys: &PublicKeys,
) -> Result<(), HaloError> {
    let Some(pin) = pins.get(user)? else {
        return Ok(());
    };
    if pin.x25519.as_bytes() == keys.x25519 && pin.ed25519.as_bytes() == keys.ed25519 {
        return Ok(());
    }
    let name = pin.username.as_deref().unwrap_or("this member");
    Err(HaloError::invalid(&format!(
        "{name}'s keys were reset. Re-add or remove {name} first."
    )))
}

fn only_manager(state: &LogState, user: Uuid) -> bool {
    state.is_manager(user)
        && state
            .members
            .iter()
            .all(|(id, m)| *id == user || m.role != Role::Manager)
}

fn stale() -> HaloError {
    HaloError::new(
        ErrorKind::Invalid,
        "The vault's keys changed meanwhile. Try again.",
        true,
    )
}

impl VaultMembers {
    /// Fetches and verifies the log and grant, caches them, and pairs them
    /// with the unlocked vault's keys. A vault whose keys fall behind the
    /// log's (another Manager rotated and this device hasn't followed yet) is
    /// "try again".
    pub(crate) fn refresh(&self) -> Result<Fresh, HaloError> {
        let fresh = self.refresh_unchecked()?;
        if fresh.keys.key_id != fresh.state.key_id {
            return Err(stale());
        }
        Ok(fresh)
    }

    /// [`Self::refresh`] without the check that this device holds the log's
    /// current keys.
    pub(crate) fn refresh_unchecked(&self) -> Result<Fresh, HaloError> {
        let me = self.account.keys_copy()?;
        // Fetching and storing are one step under the vault's key lock: a
        // slower fetch can't be stored over what a rekey stored meanwhile.
        let key_lock = self.account.follow().key_lock(self.vault);
        let _held = key_lock.lock().unwrap_or_else(|e| e.into_inner());
        let stored = self.core.stored_trust()?;
        let Fetched { verified, cache } =
            self.account
                .fetch_trust(self.vault, &stored, Some(&self.core), &me)?;
        // The keys of the vault's own generation are stored (a widened or
        // narrowed grant included, and a wider one re-pulls); a newer
        // generation stays uncached until this device follows it (its rows
        // and cache move together, `HaloCore::adopt_rekey`).
        self.account
            .adopt_current(&self.core, self.vault, verified.keys, &cache)?;
        Ok(Fresh {
            state: verified.state,
            log: cache.log,
            keys: self.core.server_keys()?,
            me,
            pins: self.account.pins()?,
        })
    }

    pub(crate) fn my_id(&self) -> Uuid {
        self.account.user_id()
    }

    pub(crate) fn require_manager(&self, fresh: &Fresh) -> Result<(), HaloError> {
        if fresh.state.is_manager(self.my_id()) {
            Ok(())
        } else {
            Err(HaloError::not_allowed("Only a Manager can do that."))
        }
    }

    /// Rotates the vault's keys now and returns when it is done
    /// ([`crate::server_rotation`]). `DerivedCak` (§6.3) runs *before* a
    /// change and must leave the vault with a random CAK, or fail: the change
    /// then isn't made. The others are for a rotation that is already due.
    ///
    /// Fails (retryable) while a rotation of this vault is running on this
    /// device or another Manager's is open.
    pub(crate) fn rotate_vault(&self, reason: RotationReason) -> Result<(), HaloError> {
        crate::server_rotation::rotate_now(self, reason)
    }

    /// Builds a change from a fresh, verified vault and posts it. A
    /// `log_conflict` is retried once, and so is a rotation that ran first
    /// ([`Step::Again`]), each from a fresh fetch. Returns whether an entry
    /// was posted.
    pub(crate) fn mutate(
        &self,
        build: impl Fn(&Fresh) -> Result<Step, HaloError>,
    ) -> Result<bool, HaloError> {
        let (mut conflicts, mut again) = (0, 0);
        loop {
            let fresh = self.refresh()?;
            match build(&fresh)? {
                Step::Nothing => return Ok(false),
                Step::Again => {
                    again += 1;
                    if again > 1 {
                        return Err(stale());
                    }
                }
                Step::Post(posting, then) => {
                    if self.post(&posting)? {
                        if then.is_some() {
                            // Posted: the server wants the keys rotated. It runs in
                            // the background and is retried at the next open if it fails.
                            crate::server_rotation::rotate_in_background(
                                &self.account,
                                &self.entry_id,
                            );
                        }
                        return Ok(true);
                    }
                    conflicts += 1;
                    if conflicts > 1 {
                        return Err(HaloError::new(
                            ErrorKind::Unexpected,
                            "The member list keeps changing. Try again.",
                            true,
                        ));
                    }
                }
            }
        }
    }

    /// Posts; false on `log_conflict`.
    fn post(&self, posting: &Posting) -> Result<bool, HaloError> {
        let vault = self.vault;
        let sent = self.account.call_raw(|api, access| async move {
            match posting {
                Posting::Append(r) => api.append_log(&access, vault, r).await.map(|_| ()),
                Posting::Leave(r) => api.leave(&access, vault, r).await,
                Posting::Escrow(r) => api.put_escrow(&access, vault, r).await.map(|_| ()),
            }
        })?;
        match sent {
            Ok(()) => Ok(true),
            Err(e) if e.code() == Some(ErrorCode::LogConflict) => Ok(false),
            Err(e) => Err(from_client(e, &self.account.host())),
        }
    }

    /// The keys to seal to `user` for an add: their pin, refreshed from a
    /// search by the name the pin holds. A changed pin refuses.
    fn candidate_keys(&self, pins: &PinStore, user: Uuid) -> Result<PublicKeys, HaloError> {
        let pin = pins
            .get(user)?
            .ok_or_else(|| HaloError::invalid("Look this person up first."))?;
        if let Some(name) = pin.username.clone() {
            let found = self
                .account
                .call(|api, access| {
                    let name = name.clone();
                    async move { api.users(&access, &name).await }
                })?
                .users
                .into_iter()
                .find(|u| u.id == user);
            // Not found (disabled, or beyond the first results): the pin
            // stands, and the server checks the keys against its own.
            if let Some(u) = found {
                self.observe(&[u])?;
            }
        }
        let pin = pins
            .get(user)?
            .ok_or_else(|| HaloError::invalid("Look this person up first."))?;
        if pin.changed.is_some() {
            return Err(HaloError::key_changed(
                pin.username.as_deref().unwrap_or("This person"),
            ));
        }
        Ok(PublicKeys {
            x25519: pin
                .x25519
                .as_bytes()
                .try_into()
                .map_err(|_| HaloError::not_found())?,
            ed25519: pin
                .ed25519
                .as_bytes()
                .try_into()
                .map_err(|_| HaloError::not_found())?,
        })
    }

    /// Pins (or compares) search results, and returns each result's check.
    fn observe(&self, users: &[UserOut]) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
        let mut seen = BTreeMap::new();
        let mut names = HashMap::new();
        for u in users {
            let Ok(keys) = UserPublicKeys::from_slices(
                u.public_x25519.as_bytes(),
                u.public_ed25519.as_bytes(),
            ) else {
                continue;
            };
            seen.insert(
                u.id,
                PublicKeys {
                    x25519: keys.x25519,
                    ed25519: keys.ed25519,
                },
            );
            names.insert(u.id, u.username.clone());
        }
        self.account.observe_people(&seen, &names)
    }

    /// The sealed keys and credential-key commitments for `user` (with
    /// `keys`) holding `scope`, from the unlocked vault's current keys.
    ///
    /// `kept` is what the member's scope already names. A kept credential
    /// that was deleted since ([`Self::deleted_since`]) stays in the scope
    /// harmlessly (§6.1): it gets a random key nobody uses, as a rotation
    /// gives it, so the entry and the grant stay whole. Every other id, newly
    /// chosen or kept, must be one of the vault's credentials here.
    fn seal_for(
        &self,
        fresh: &Fresh,
        user: Uuid,
        keys: &PublicKeys,
        scope: &Scope,
        kept: &[Uuid],
    ) -> Result<(GrantKeys, Vec<CkCommitment>), HaloError> {
        let to = public_of(keys);
        let vault = self.vault;
        let wrapped_vk =
            seal_vault_key(&to, vault, user, &fresh.keys.vk).map_err(HaloError::from_vault)?;
        let mut grant = GrantKeys {
            user_id: user,
            wrapped_vk: Blob(wrapped_vk),
            wrapped_cak: None,
            wrapped_cks: Vec::new(),
        };
        let mut commits = Vec::new();
        match scope {
            Scope::All => {
                if fresh.state.cak_key_id != CAK_DERIVED_KEY_ID {
                    let (_, cak) = fresh
                        .keys
                        .cak
                        .as_ref()
                        .filter(|(id, _)| *id == fresh.state.cak_key_id)
                        .ok_or_else(stale)?;
                    let sealed = seal_cak(&to, vault, user, cak).map_err(HaloError::from_vault)?;
                    grant.wrapped_cak = Some(Blob(sealed));
                }
            }
            Scope::None => {}
            Scope::Selected(ids) => {
                let gone = self.deleted_since(ids, kept)?;
                let cks = self.core.with_unlocked(|repo, _, _, _| {
                    let live: Vec<Uuid> =
                        ids.iter().filter(|id| !gone.contains(id)).copied().collect();
                    let mut cks = repo.credential_keys(&live).map_err(|e| match e {
                        RepoError::Unresealable(_) => HaloError::invalid(
                            "One of those credentials can't be shared. Pick from the vault's credentials.",
                        ),
                        other => HaloError::from_repo(other),
                    })?;
                    cks.extend(gone.into_iter().map(|id| (id, VaultKey::generate())));
                    Ok(cks)
                })?;
                for id in ids {
                    let ck = &cks[id];
                    let sealed = seal_credential_key(&to, vault, user, *id, ck)
                        .map_err(HaloError::from_vault)?;
                    grant.wrapped_cks.push(SealedCk {
                        credential_id: *id,
                        sealed: Blob(sealed),
                    });
                    commits.push(CkCommitment {
                        credential_id: *id,
                        commitment: commit_credential_key(ck, vault, *id),
                    });
                }
            }
        }
        Ok((grant, commits))
    }

    /// The ids in `ids` that `kept` (what the scope already named) names and
    /// that were deleted since. Only this device's copy can tell, and not
    /// having a credential isn't the same as its being deleted: this device
    /// may not have pulled it yet. A local tombstone (a delete still to be
    /// sent) counts. A kept id with no local copy at all is pulled for first;
    /// one still missing after that is deleted on the server. Without the
    /// pull nothing is decided: a random key for a credential that exists
    /// would be committed in its place and the member could no longer open it.
    fn deleted_since(&self, ids: &[Uuid], kept: &[Uuid]) -> Result<Vec<Uuid>, HaloError> {
        // Kept ids this device has no live credential for: (tombstoned, absent).
        let missing = || {
            self.core.with_unlocked(|repo, _, credentials, _| {
                let (mut tombstoned, mut absent) = (Vec::new(), Vec::new());
                for id in ids
                    .iter()
                    .filter(|id| kept.contains(id) && !credentials.contains_key(id))
                {
                    match repo.store().get(*id).map_err(HaloError::from_store)? {
                        Some(row) if row.deleted => tombstoned.push(*id),
                        // A live row this device can't read: not deleted.
                        Some(_) => {}
                        None => absent.push(*id),
                    }
                }
                Ok((tombstoned, absent))
            })
        };
        let (tombstoned, absent) = missing()?;
        if absent.is_empty() {
            return Ok(tombstoned);
        }
        self.account.pull_vault(&self.core).map_err(|_| {
            HaloError::invalid(
                "This device hasn't synced all of this vault's credentials yet. Sync and try again.",
            )
        })?;
        let (mut gone, absent) = missing()?;
        gone.extend(absent);
        Ok(gone)
    }

    /// An `add` (`adding`) or a `change` of `user` to `role` and `scope`,
    /// with the keys that scope needs sealed to `keys`. `via_rules` names the
    /// group rules that fulfil it (strictly ascending; empty for a change
    /// made by hand), see [`crate::server_grants`].
    pub(crate) fn grant_step(&self, fresh: &Fresh, grant: Grant) -> Result<Step, HaloError> {
        let Grant {
            user,
            keys,
            role,
            scope,
            adding,
            via_rules,
        } = grant;
        // A Manager always holds every credential.
        let scope = if role == Role::Manager {
            Scope::All
        } else {
            scope
        };
        if fresh.state.cak_key_id == CAK_DERIVED_KEY_ID && scope != Scope::All {
            // §6.3: everyone with the VK can derive this CAK.
            self.rotate_vault(RotationReason::DerivedCak)?;
            return Ok(Step::Again);
        }
        let narrowed = !adding
            && fresh
                .state
                .member(user)
                .is_some_and(|m| m.scope.narrowed_by(&scope));
        let kept: Vec<Uuid> = match fresh.state.member(user).map(|m| &m.scope) {
            Some(Scope::Selected(ids)) if !adding => ids.clone(),
            _ => Vec::new(),
        };
        if user != self.my_id() {
            require_sealable(&fresh.pins, user, &keys)?;
        }
        let (grant, ck_commits) = self.seal_for(fresh, user, &keys, &scope, &kept)?;
        let body = if adding {
            EntryBody::Add {
                user,
                keys,
                role,
                scope,
                ck_commits,
                via_rules,
            }
        } else {
            EntryBody::Change {
                user,
                role,
                scope,
                ck_commits,
                via_rules,
            }
        };
        let entry = sign(
            &fresh.me,
            fresh.state.next_entry(self.my_id(), now_secs(), body),
        )?;
        Ok(Step::Post(
            Posting::Append(AppendLogRequest {
                escrow: None,
                entry: Blob(entry.to_bytes().to_vec()),
                grant: Some(grant),
            }),
            narrowed.then_some(RotationReason::Narrowed),
        ))
    }

    pub(crate) fn change_step(
        &self,
        fresh: &Fresh,
        user: Uuid,
        role: Role,
        scope: &Scope,
    ) -> Result<Step, HaloError> {
        self.require_manager(fresh)?;
        let member = fresh.state.member(user).ok_or_else(HaloError::not_found)?;
        if let Some(pin) = fresh.pins.get(user)? {
            if pin.changed.is_some() {
                return Err(HaloError::key_changed(
                    pin.username.as_deref().unwrap_or("This person"),
                ));
            }
        }
        if role != Role::Manager && only_manager(&fresh.state, user) {
            return Err(HaloError::last_manager());
        }
        let wanted = if role == Role::Manager {
            &Scope::All
        } else {
            scope
        };
        if member.role == role && member.scope == *wanted {
            return Ok(Step::Nothing);
        }
        self.grant_step(
            fresh,
            Grant {
                user,
                keys: member.keys,
                role,
                scope: wanted.clone(),
                adding: false,
                via_rules: Vec::new(),
            },
        )
    }

    // A sharing edit changes only scope. Re-read both scope and role on every retry.
    pub(crate) fn sharing_step(
        &self,
        fresh: &Fresh,
        user: Uuid,
        id: Uuid,
        hold: bool,
    ) -> Result<Step, HaloError> {
        let Some(member) = fresh.state.member(user) else {
            return Ok(Step::Nothing);
        };
        let mut ids = match &member.scope {
            Scope::Selected(ids) => ids.clone(),
            Scope::None | Scope::All => Vec::new(),
        };
        if hold == ids.contains(&id) || matches!(member.scope, Scope::All) {
            return Ok(Step::Nothing);
        }
        if hold {
            ids.push(id);
            ids.sort();
        } else {
            ids.retain(|c| *c != id);
        }
        let scope = if ids.is_empty() {
            Scope::None
        } else {
            Scope::Selected(ids)
        };
        self.change_step(fresh, user, member.role, &scope)
    }

    fn change_to(&self, user: Uuid, role: Role, scope: &Scope) -> Result<bool, HaloError> {
        self.mutate(|fresh| self.change_step(fresh, user, role, scope))
    }
}

fn not_pending() -> HaloError {
    HaloError::new(
        ErrorKind::NotFound,
        "That person isn't waiting to be re-added. Look at the list again.",
        false,
    )
}

impl VaultMembers {
    fn shown_recovers(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, PublicKeys>> {
        self.shown_recovers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// `GET /vaults/{v}/pending-recovers`, kept to members of the verified
    /// log whose keys there differ from the new ones, with those new keys.
    fn pending_in(
        &self,
        fresh: &Fresh,
    ) -> Result<Vec<(ManagerPendingRecover, PublicKeys)>, HaloError> {
        let vault = self.vault;
        let listed = self.account.call(|api, access| async move {
            api.manager_pending_recovers(&access, vault).await
        })?;
        Ok(listed
            .into_iter()
            .filter_map(|p| {
                let keys = wire_keys(&p.new_public_x25519, &p.new_public_ed25519)?;
                let member = fresh.state.member(p.user_id)?;
                (member.keys != keys).then_some((p, keys))
            })
            .collect())
    }

    /// A served `key_reset` for `user`, when this device has a recovery
    /// pin: signed by that key, naming `user`, one of `old` (their keys in
    /// the log, or the ones this device pins for them) as old and `new` as
    /// new. `KeysMismatch` otherwise.
    fn check_key_reset(
        fresh: &Fresh,
        user: Uuid,
        old: &[Option<PublicKeys>],
        new: &PublicKeys,
        statement: &[u8],
    ) -> Result<(), HaloError> {
        let Some(recovery) = fresh.pins.recovery_pin()? else {
            return Ok(());
        };
        let reset =
            SignedKeyReset::from_bytes(statement).map_err(|_| HaloError::keys_mismatch())?;
        let st = &reset.statement;
        if reset.verify(&recovery.ed25519).is_err()
            || st.user_id != user
            || !old.contains(&Some(st.old))
            || st.new != *new
        {
            return Err(HaloError::keys_mismatch());
        }
        Ok(())
    }

    /// The vault's keys for a member given `keys`, by their role and scope
    /// in the log: a Selected scope gets the keys of its live credentials,
    /// each the one the log commits to (a `recover` commits to nothing new).
    fn seal_recovered(
        &self,
        fresh: &Fresh,
        user: Uuid,
        keys: &PublicKeys,
        member: &Member,
    ) -> Result<GrantKeys, HaloError> {
        let scope = match &member.scope {
            Scope::Selected(ids) => {
                let gone = self.deleted_since(ids, ids)?;
                Scope::Selected(
                    ids.iter()
                        .filter(|id| !gone.contains(id))
                        .copied()
                        .collect(),
                )
            }
            other => other.clone(),
        };
        let (grant, commits) = self.seal_for(fresh, user, keys, &scope, &[])?;
        if commits.iter().any(|c| !member.ck_commits.contains(c)) {
            return Err(HaloError::keys_mismatch());
        }
        Ok(grant)
    }

    /// The `recover` of `user` with the keys `shown`, after every check
    /// (see the module docs).
    fn readd_step(&self, fresh: &Fresh, user: Uuid, shown: PublicKeys) -> Result<Step, HaloError> {
        self.require_manager(fresh)?;
        let member = fresh.state.member(user).ok_or_else(not_pending)?;
        let (pending, new) = self
            .pending_in(fresh)?
            .into_iter()
            .find(|(p, _)| p.user_id == user)
            .ok_or_else(not_pending)?;
        let name = if pending.username.is_empty() {
            "This person".to_owned()
        } else {
            pending.username.clone()
        };
        if new != shown {
            return Err(HaloError::key_changed(&name));
        }
        // The keys the server holds for them now; a re-add that can't be
        // checked against them isn't made.
        let unchecked = || {
            HaloError::new(
                ErrorKind::KeysMismatch,
                format!("Halo couldn't check {name}'s new keys with the server. Try again later."),
                true,
            )
        };
        if pending.username.is_empty() {
            return Err(unchecked());
        }
        let found = self
            .account
            .call(|api, access| {
                let name = pending.username.clone();
                async move { api.users(&access, &name).await }
            })?
            .users
            .into_iter()
            .find(|u| u.id == user)
            .ok_or_else(unchecked)?;
        if wire_keys(&found.public_x25519, &found.public_ed25519) != Some(new) {
            return Err(HaloError::key_changed(&name));
        }
        if let Some(statement) = &pending.key_reset {
            let pinned = fresh.pins.pinned_keys(user)?;
            Self::check_key_reset(
                fresh,
                user,
                &[Some(member.keys), pinned],
                &new,
                statement.as_bytes(),
            )?;
        }
        let grant = self.seal_recovered(fresh, user, &new, member)?;
        let entry = sign(
            &fresh.me,
            fresh.state.next_entry(
                self.my_id(),
                now_secs(),
                EntryBody::Recover { user, keys: new },
            ),
        )?;
        Ok(Step::Post(
            Posting::Append(AppendLogRequest {
                escrow: None,
                entry: Blob(entry.to_bytes().to_vec()),
                grant: Some(grant),
            }),
            Some(RotationReason::Recovered),
        ))
    }

    /// Usernames for the users of a verified log: from the pins (which
    /// verifying fills from the server), and this account's own.
    pub(crate) fn usernames(&self, pins: &PinStore) -> Result<HashMap<Uuid, String>, HaloError> {
        let mut names = pins.usernames()?;
        names.insert(self.my_id(), self.account.username());
        Ok(names)
    }
}

#[uniffi::export]
impl VaultMembers {
    /// The vault's members with their trust state, as verified now.
    pub fn list(&self) -> Result<MembersInfo, HaloError> {
        // Reading only: fine while this device is a step behind a rotation.
        let fresh = self.refresh_unchecked()?;
        let vault = self.vault;
        let listed = self
            .account
            .call(|api, access| async move { api.members(&access, vault).await })?;
        let names: HashMap<Uuid, (String, bool)> = listed
            .members
            .into_iter()
            .map(|m| (m.user_id, (m.username, m.admin_removed)))
            .collect();
        let me = self.my_id();
        let group_names = crate::server_rules::group_names(&fresh.log);
        let mut members = Vec::new();
        for (id, member) in &fresh.state.members {
            let pin = fresh.pins.get(*id)?;
            let (served, departed) = names.get(id).cloned().unwrap_or_default();
            let username = if served.is_empty() {
                pin.as_ref()
                    .and_then(|p| p.username.clone())
                    .unwrap_or_default()
            } else {
                served
            };
            members.push(MemberInfo {
                user_id: id.to_string(),
                username,
                role: role_out(member.role),
                scope: scope_out(&member.scope),
                trust: if *id == me {
                    KeyTrust::Verified
                } else if pin.as_ref().is_some_and(|p| {
                    p.x25519.as_bytes() != member.keys.x25519
                        || p.ed25519.as_bytes() != member.keys.ed25519
                }) {
                    // The pin moved past the keys this vault still names
                    // (a reset not re-added here yet).
                    KeyTrust::KeyChanged
                } else {
                    trust_of(pin.as_ref())
                },
                fingerprint: fingerprint_info(*id, &public_of(&member.keys)),
                is_me: *id == me,
                departed,
                via_groups: crate::server_rules::via_groups(&group_names, &member.via_rules),
            });
        }
        members.sort_by(|a, b| {
            a.username
                .to_lowercase()
                .cmp(&b.username.to_lowercase())
                .then(a.user_id.cmp(&b.user_id))
        });
        let my_role = fresh
            .state
            .member(me)
            .map(|m| role_out(m.role))
            .ok_or_else(HaloError::log_mismatch)?;
        // The server's flag, or the verified log's own account: a server that
        // hides a pending rotation doesn't hide the banner (§3.2).
        let rotation_due =
            listed.rotation_due || crate::server_rotation::log_rotation_due(self.vault, &fresh.log);
        Ok(MembersInfo {
            members,
            my_role,
            rotation_due,
            rotating: self.account.follow().is_rotating(self.vault),
        })
    }

    /// Users whose names start with `query` (not you), pinned on first sight.
    /// A person whose keys differ from their pin shows as `KeyChanged`.
    pub fn search_users(&self, query: String) -> Result<Vec<UserCandidate>, HaloError> {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let found = self
            .account
            .call(|api, access| {
                let query = query.clone();
                async move { api.users(&access, &query).await }
            })?
            .users;
        let users: Vec<UserOut> = found.into_iter().filter(|u| u.id != self.my_id()).collect();
        let checks = self.observe(&users)?;
        let pins = self.account.pins()?;
        let mut out = Vec::new();
        for u in users {
            let Some(check) = checks.get(&u.id) else {
                continue;
            };
            let Ok(keys) = UserPublicKeys::from_slices(
                u.public_x25519.as_bytes(),
                u.public_ed25519.as_bytes(),
            ) else {
                continue;
            };
            let trust = match check {
                PinCheck::Changed => KeyTrust::KeyChanged,
                PinCheck::New => KeyTrust::New,
                PinCheck::Match => trust_of(pins.get(u.id)?.as_ref()),
            };
            out.push(UserCandidate {
                user_id: u.id.to_string(),
                username: u.username,
                trust,
                fingerprint: fingerprint_info(u.id, &keys),
            });
        }
        Ok(out)
    }

    /// Adds `user_id` (look them up with `search_users` first) as `role` with
    /// `scope`, sealing the keys that scope needs. A Manager always gets scope
    /// All. `KeyChanged` refuses a person whose keys changed;
    /// `NotAllowed` is for non-Managers.
    pub fn add(
        &self,
        user_id: String,
        role: MemberRole,
        scope: CredentialScope,
    ) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        let (role, scope) = (role_in(role), scope_in(scope)?);
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            if fresh.state.member(user).is_some() {
                return Err(HaloError::invalid("That person is already a member."));
            }
            let keys = self.candidate_keys(&fresh.pins, user)?;
            self.grant_step(
                fresh,
                Grant {
                    user,
                    keys,
                    role,
                    scope: scope.clone(),
                    adding: true,
                    via_rules: Vec::new(),
                },
            )
        })?;
        Ok(())
    }

    /// Changes a member's role and scope. Narrowing the scope cuts access at
    /// once and asks for a key rotation. Demoting the only Manager is
    /// `LastManager`.
    pub fn change(
        &self,
        user_id: String,
        role: MemberRole,
        scope: CredentialScope,
    ) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        self.change_to(user, role_in(role), &scope_in(scope)?)?;
        Ok(())
    }

    /// Removes a member and asks for a key rotation.
    pub fn remove(&self, user_id: String) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        if user == self.my_id() {
            return Err(HaloError::invalid("Use Leave Vault to remove yourself."));
        }
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            if fresh.state.member(user).is_none() {
                return Err(HaloError::not_found());
            }
            let entry = sign(
                &fresh.me,
                fresh
                    .state
                    .next_entry(self.my_id(), now_secs(), EntryBody::Remove { user }),
            )?;
            Ok(Step::Post(
                Posting::Append(AppendLogRequest {
                    escrow: None,
                    entry: Blob(entry.to_bytes().to_vec()),
                    grant: None,
                }),
                Some(RotationReason::Removed),
            ))
        })?;
        Ok(())
    }

    /// Leaves the vault (signs your own removal). The only Manager can't
    /// (`LastManager`). The server then tells this device the vault is gone.
    pub fn leave(&self) -> Result<(), HaloError> {
        let me = self.my_id();
        self.mutate(|fresh| {
            if only_manager(&fresh.state, me) {
                return Err(HaloError::last_manager());
            }
            let entry = sign(
                &fresh.me,
                fresh
                    .state
                    .next_entry(me, now_secs(), EntryBody::Remove { user: me }),
            )?;
            Ok(Step::Post(
                Posting::Leave(LeaveRequest {
                    entry: Blob(entry.to_bytes().to_vec()),
                }),
                None,
            ))
        })?;
        Ok(())
    }

    /// Your own fingerprint, for the other person to compare.
    pub fn my_fingerprint(&self) -> FingerprintInfo {
        fingerprint_info(self.my_id(), &self.me)
    }

    /// Marks a person's pinned key as compared in person. `shown` is the
    /// fingerprint the user compared: only that key is vouched for.
    /// `Invalid` if an approved reset replaced it meanwhile; `KeyChanged` if
    /// their key changed; `NotFound` if this device has no pin for them.
    pub fn mark_verified(&self, user_id: String, shown: FingerprintInfo) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        let compared = match Fingerprint::parse_qr(&shown.qr_payload) {
            Some((owner, compared)) if owner == user => compared,
            _ => return Err(HaloError::invalid("That isn't this person's fingerprint.")),
        };
        let pins = self.account.pins()?;
        match pins.set_verified_if(user, true, Some(&compared))? {
            SetVerified::Done => Ok(()),
            SetVerified::NoPin => Err(HaloError::not_found()),
            SetVerified::Changed => {
                let pin = pins.get(user)?;
                let changed = pin.as_ref().is_some_and(|p| p.changed.is_some());
                let name = pin
                    .and_then(|p| p.username)
                    .unwrap_or_else(|| "This person".into());
                if changed {
                    return Err(HaloError::key_changed(&name));
                }
                // An approved reset moved the pin: the new key is fine to
                // use, but it isn't the one on screen. Not `KeyChanged`, which
                // the apps show as a warning to remove the person.
                Err(HaloError::new(
                    ErrorKind::Invalid,
                    format!(
                        "{name}'s fingerprint changed while you were comparing it. \
                         Close this, look them up again and compare the new one."
                    ),
                    false,
                ))
            }
        }
    }

    /// A scanned QR code: true (and the person is marked verified) when it
    /// matches the key pinned for them, false when it doesn't or they have
    /// no unchanged pin. `Invalid` when it isn't a Halo fingerprint code.
    pub fn verify_qr(&self, payload: String) -> Result<bool, HaloError> {
        let (user, scanned) = Fingerprint::parse_qr(payload.trim())
            .ok_or_else(|| HaloError::invalid("That isn't a Halo fingerprint code."))?;
        Ok(self
            .account
            .pins()?
            .set_verified_if(user, true, Some(&scanned))?
            == SetVerified::Done)
    }

    /// Whether the vault is recoverable by the server's Recovery admins, as
    /// its verified member list says, with the recovery key's fingerprint
    /// while on. Every member may ask; offline it answers from the member
    /// list this device verified last.
    pub fn recovery(&self) -> Result<VaultRecovery, HaloError> {
        self.recovery_view()
    }

    /// Turns admin recovery on or off (Managers only, `NotAllowed`
    /// otherwise). On signs `recovery_on` naming the server's recovery key
    /// with the vault's keys escrowed to it: `RecoveryNotSetUp` while the
    /// server has none, `RecoveryKeyChanged` when this device can't trust
    /// it (a vault already on is moved only along signed successors, never
    /// back to an older key). Off signs `recovery_off`; the server drops the
    /// escrow and a key rotation follows; `Invalid` for a vault that was
    /// never turned on. A vault turned off is never turned on by itself.
    pub fn set_recovery(&self, on: bool) -> Result<(), HaloError> {
        self.switch_recovery(on)
    }

    /// After `recovery_key_changed`: the Manager compared the server's new
    /// recovery key's `fingerprint` (the six groups of five digits that
    /// event gave) with a Recovery admin and trusts that key. Only that key:
    /// when the server's key no longer has this fingerprint, nothing is
    /// pinned or sealed (`RecoveryKeyChanged`; show the new one and ask
    /// again). Otherwise the device's pin moves to it and, unless recovery is
    /// off, the vault moves to it with a fresh escrow; a vault already on a
    /// newer key than this one is never moved back. Managers only
    /// (`NotAllowed`); `RecoveryNotSetUp` when the server has no key.
    pub fn trust_new_recovery_key(&self, fingerprint: String) -> Result<(), HaloError> {
        self.trust_new_key(&fingerprint)
    }

    /// Members whose keys an admin reset and who wait for a Manager to
    /// re-add them (spec 2026-11-11 §5.5; `pending_recovers_changed` says
    /// when to ask again), with their new keys' fingerprints. Managers only
    /// (`NotAllowed`). `readd` acts on what this call showed last.
    pub fn pending_recovers(&self) -> Result<Vec<PendingRecoverInfo>, HaloError> {
        let fresh = self.refresh_unchecked()?;
        self.require_manager(&fresh)?;
        let pending = self.pending_in(&fresh)?;
        *self.shown_recovers() = pending.iter().map(|(p, k)| (p.user_id, *k)).collect();
        Ok(pending
            .into_iter()
            .map(|(p, keys)| PendingRecoverInfo {
                user_id: p.user_id.to_string(),
                username: p.username,
                fingerprint: fingerprint_of(&keys),
                approved_at: p.approved_at,
                approved_by: p.approved_by_name,
            })
            .collect())
    }

    /// **Re-add**: gives a member whose keys were reset the vault's keys
    /// again, with the same role and scope, sealed to the new keys
    /// `pending_recovers` showed (signs `recover`; a key rotation follows).
    /// `NotFound` when they aren't listed there (any more); `KeyChanged`
    /// when the server now has other keys for them than the ones shown;
    /// `KeysMismatch` when the signed reset doesn't check out against this
    /// device's recovery pin. Managers only (`NotAllowed`); nobody re-adds
    /// themselves.
    pub fn readd(&self, user_id: String) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        if user == self.my_id() {
            return Err(HaloError::invalid("Another Manager has to re-add you."));
        }
        let shown = self
            .shown_recovers()
            .get(&user)
            .copied()
            .ok_or_else(not_pending)?;
        self.mutate(|fresh| self.readd_step(fresh, user, shown))?;
        self.shown_recovers().remove(&user);
        Ok(())
    }

    /// **Remove Instead**: removes a member whose keys were reset rather
    /// than re-adding them (as `remove`; a key rotation follows).
    pub fn remove_instead(&self, user_id: String) -> Result<(), HaloError> {
        let user = parse_user(&user_id)?;
        self.remove(user_id)?;
        self.shown_recovers().remove(&user);
        Ok(())
    }

    /// Members ▸ History: every entry of the verified member list, newest
    /// first, in plain English, with the time its signer claimed. Every
    /// member may ask; it fetches nothing beyond the verification.
    pub fn history(&self) -> Result<Vec<HistoryItem>, HaloError> {
        let fresh = self.refresh_unchecked()?;
        let names = self.usernames(&fresh.pins)?;
        Ok(crate::server_history::history_of(&fresh.log, &|u| {
            names.get(&u).cloned()
        }))
    }

    /// The vault's credentials by name, for the scope picker.
    pub fn credentials(&self) -> Result<Vec<CredentialChoice>, HaloError> {
        self.core.with_unlocked(|_, _, credentials, _| {
            let mut out: Vec<CredentialChoice> = credentials
                .values()
                .map(|c| CredentialChoice {
                    id: c.id.to_string(),
                    name: c.name.clone(),
                })
                .collect();
            out.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then(a.id.cmp(&b.id))
            });
            Ok(out)
        })
    }

    /// The members with a Selected scope that holds the credential.
    pub fn credential_sharing(&self, credential_id: String) -> Result<Vec<String>, HaloError> {
        let id = Uuid::parse_str(&credential_id).map_err(|_| HaloError::not_found())?;
        let fresh = self.refresh_unchecked()?;
        Ok(fresh
            .state
            .members
            .iter()
            .filter(|(_, m)| matches!(&m.scope, Scope::Selected(ids) if ids.contains(&id)))
            .map(|(user, _)| user.to_string())
            .collect())
    }

    /// Makes `user_ids` the members with a Selected (or no) scope who hold
    /// the credential, posting one `change` entry per member affected: those
    /// added get its key, those dropped lose it (a narrowing, so a rotation
    /// follows). Members who read every credential always hold it and are
    /// left alone; anyone else listed must be a member.
    pub fn set_credential_sharing(
        &self,
        credential_id: String,
        user_ids: Vec<String>,
    ) -> Result<(), HaloError> {
        let id = Uuid::parse_str(&credential_id).map_err(|_| HaloError::not_found())?;
        let wanted = user_ids
            .iter()
            .map(|u| parse_user(u))
            .collect::<Result<Vec<_>, _>>()?;
        let fresh = self.refresh()?;
        self.require_manager(&fresh)?;
        self.core.with_unlocked(|repo, _, _, _| {
            repo.credential_keys(&[id])
                .map(|_| ())
                .map_err(|_| HaloError::not_found())
        })?;
        if let Some(stranger) = wanted.iter().find(|u| fresh.state.member(**u).is_none()) {
            return Err(HaloError::invalid(&format!(
                "{stranger} isn't a member of this vault."
            )));
        }
        for (&user, member) in &fresh.state.members {
            if !matches!(member.scope, Scope::All) {
                let hold = wanted.contains(&user);
                self.mutate(|fresh| self.sharing_step(fresh, user, id, hold))?;
            }
        }
        Ok(())
    }
}

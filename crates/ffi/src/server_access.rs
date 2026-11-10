//! What a member may do in a shared vault, and "Save for me" (shared-vault
//! spec §2, §6.1, §7).
//!
//! # Access
//!
//! [`HaloCore::access`] reads the member's role and credential scope from the
//! member log this device cached (verified when it was stored, and replayed
//! here), so it works offline and follows every verified change. It is `None`
//! for iCloud and local vaults, where the person can do everything. A server
//! vault whose cached log can't be replayed reads as view-only with no
//! credentials: the server enforces the same table, so this only affects what
//! the app offers.
//!
//! # Save for me
//!
//! A member who can't read the credential a computer needs keeps their own
//! sign-in for it: an `overlay` record `{ host_id, credential }` sealed under
//! their Personal Key, which only they can read (the server serves it to its
//! owner alone). The Personal Key is derived, never stored or sent:
//! HKDF-SHA256 of the member's X25519 secret, with the vault and user ids
//! ([`halo_core_vault::UserKeyPair::personal_key`]). Every device of the
//! person derives the same key when it opens the vault (with the keys the
//! verified grant opens to), so a server can't supply another one, and saved
//! sign-ins work whenever the vault is unlocked, offline included.
//!
//! Connecting resolves a computer's sign-in in this order: its own or
//! inherited credential if this device can decrypt it (one it can't is just
//! absent, never an error), then the member's overlay for the computer, then
//! the usual "needs a credential" prompt.

use halo_core_store::Store;
use halo_vault_log::{replay, LogEntry, Role, Scope};
use uuid::Uuid;

use crate::credentials::CredentialInput;
use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::server_members::{role_out, scope_out, CredentialScope, MemberRole};
use crate::server_trust::{decode_log, META_SERVER_CHECKPOINT, META_SERVER_LOG};
use crate::server_vault::META_SERVER_USER;
use crate::tree::parse_id;

/// The member's role and scope in a shared vault, and what that lets the app
/// offer. Returned by [`HaloCore::access`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VaultAccess {
    pub role: MemberRole,
    pub scope: CredentialScope,
    /// Editor or Manager: create, change and delete computers and folders.
    pub can_edit: bool,
    /// Editor or Manager with scope All: create and delete shared credentials.
    pub can_create_credentials: bool,
    /// Manager: the vault's settings (its name) and its members.
    pub can_manage: bool,
}

/// One sign-in the member saved for themselves.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SavedSignIn {
    pub host_id: String,
    /// The computer's name in the vault.
    pub host_name: String,
    pub username: String,
}

/// What a member's access was last computed from (the user and the log's
/// head), so `access()` replays the log only when it changed.
#[derive(Default)]
pub(crate) struct AccessMemo(Option<(Vec<u8>, VaultAccess)>);

fn access_of(vault: Uuid, user: Uuid, log: &[LogEntry]) -> VaultAccess {
    let member = replay(vault, log)
        .ok()
        .and_then(|state| state.members.get(&user).cloned());
    let (role, scope) = member.map_or((Role::Viewer, Scope::None), |m| (m.role, m.scope));
    let can_edit = role != Role::Viewer;
    VaultAccess {
        role: role_out(role),
        can_edit,
        can_create_credentials: can_edit && scope == Scope::All,
        can_manage: role == Role::Manager,
        scope: scope_out(&scope),
    }
}

/// True when the store is a shared server vault this device's member can't
/// write to as the stored member list says: a Viewer, or no longer a member.
/// Housekeeping that writes on its own (purging old Trash, re-framing old
/// credentials) skips such a vault, since the server refuses every write and
/// each refusal would be reported again at every unlock.
pub(crate) fn read_only(store: &Store) -> bool {
    let Ok(Some(user)) = store.meta_get(META_SERVER_USER) else {
        return false;
    };
    let Ok(user) = Uuid::from_slice(&user) else {
        return false;
    };
    let log = store
        .meta_get(META_SERVER_LOG)
        .ok()
        .flatten()
        .and_then(|b| decode_log(&b))
        .unwrap_or_default();
    let Some(vault) = log.first().map(LogEntry::vault_id) else {
        return false;
    };
    replay(vault, &log).is_ok_and(|state| state.member(user).is_none_or(|m| m.role == Role::Viewer))
}

impl HaloCore {
    /// Saved sign-ins are for shared server vaults; the Personal Key itself
    /// is derived when the vault opens.
    fn require_server_vault(&self) -> Result<(), HaloError> {
        if self.is_server_vault() {
            Ok(())
        } else {
            Err(HaloError::invalid(
                "Saved sign-ins are for vaults shared on a server.",
            ))
        }
    }

    fn is_server_vault(&self) -> bool {
        self.with_vault_store(|store| {
            store
                .meta_get(META_SERVER_USER)
                .map_err(HaloError::from_store)
        })
        .ok()
        .flatten()
        .flatten()
        .is_some()
    }
}

#[uniffi::export]
impl HaloCore {
    /// The member's role and credential scope in this vault, and what they
    /// allow. `None` unless the vault is shared on a server (full access).
    /// Works offline.
    pub fn access(&self) -> Option<VaultAccess> {
        let vault = self.header_vault_id()?;
        let (user, head) = self
            .with_vault_store(|store| {
                Ok((
                    store
                        .meta_get(META_SERVER_USER)
                        .map_err(HaloError::from_store)?,
                    store
                        .meta_get(META_SERVER_CHECKPOINT)
                        .map_err(HaloError::from_store)?,
                ))
            })
            .ok()??;
        let user = Uuid::from_slice(&user?).ok()?;
        let key = head.map(|head| [user.as_bytes().as_slice(), head.as_slice()].concat());
        let mut memo = self.access_memo.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(key), Some((known, access))) = (&key, &memo.0) {
            if key == known {
                return Some(access.clone());
            }
        }
        let log = self.stored_trust().map(|t| t.log).unwrap_or_default();
        let access = access_of(vault, user, &log);
        memo.0 = key.map(|key| (key, access.clone()));
        Some(access)
    }

    /// Keeps `credential` as the member's own sign-in for the computer
    /// `host_id` in this shared vault (spec §6.1 "Save for me"). Only this
    /// member can read it; connecting uses it when the computer's own
    /// credential isn't readable. Replaces an earlier one for the computer.
    ///
    /// The member's Personal Key is derived on this device when the vault
    /// opens, so this works offline. `NotFound` for an unknown computer,
    /// `Invalid` outside a server vault.
    pub fn save_for_me(
        &self,
        host_id: String,
        credential: CredentialInput,
    ) -> Result<(), HaloError> {
        let host = parse_id(&host_id)?;
        let credential = credential.into_credential()?;
        self.require_server_vault()?;
        self.write(move |repo, tree, _, now| {
            if !tree.is_live(host) || tree.get(host).and_then(|n| n.as_host()).is_none() {
                return Err(HaloError::not_found());
            }
            repo.save_overlay(host, &credential, now)
                .map_err(HaloError::from_repo)?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![host_id],
                    ..ChangeSet::default()
                },
            ))
        })
    }

    /// The sign-ins this member saved, by computer name. Empty when none, or
    /// when the vault holds no Personal Key (it is derived when the vault opens).
    pub fn saved_sign_ins(&self) -> Result<Vec<SavedSignIn>, HaloError> {
        self.with_unlocked(|repo, tree, _, _| {
            let mut seen = std::collections::HashSet::new();
            let mut rows: Vec<SavedSignIn> = repo
                .load_overlays()
                .map_err(HaloError::from_repo)?
                .into_iter()
                // Newest first: an older entry for the same computer is hidden.
                .filter(|entry| seen.insert(entry.host_id))
                .map(|entry| SavedSignIn {
                    host_id: entry.host_id.to_string(),
                    host_name: tree
                        .get(entry.host_id)
                        .map_or_else(|| "Removed computer".to_owned(), |n| n.name.clone()),
                    username: entry.credential.username,
                })
                .collect();
            rows.sort_by(|a, b| {
                a.host_name
                    .to_lowercase()
                    .cmp(&b.host_name.to_lowercase())
                    .then(a.host_id.cmp(&b.host_id))
            });
            Ok(rows)
        })
    }

    /// Forgets the member's saved sign-in for `host_id`. Nothing saved is not
    /// an error.
    pub fn delete_saved_sign_in(&self, host_id: String) -> Result<(), HaloError> {
        let host = parse_id(&host_id)?;
        self.write(move |repo, _, _, now| {
            repo.delete_overlay(host, now)
                .map_err(HaloError::from_repo)?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![host_id],
                    ..ChangeSet::default()
                },
            ))
        })
    }
}

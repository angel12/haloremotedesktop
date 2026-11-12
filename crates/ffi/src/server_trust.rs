//! Trust in a server vault (shared-vault spec §3, §4.4, §4.5, §6.2).
//!
//! A device never takes the server's word for who may open a vault or which
//! keys it uses. Opening a server vault means:
//!
//! 1. **The log.** `GET /log` (incrementally, from the entry this device last
//!    verified) is merged with the cached verified log and replayed from the
//!    genesis ([`halo_vault_log::replay`]). A log that is shorter than, or
//!    differs from, the device's checkpoint is a rollback or a fork
//!    ([`ErrorKind::MemberLogMismatch`]).
//! 2. **Pins.** Every user in the log is pinned on first sight in
//!    `pins.json`, but only once the whole open has verified (the grant's keys
//!    included): a log that is refused pins nobody. A user whose keys differ
//!    from their pin is "key changed"; when they signed an entry the vault
//!    stays closed ([`ErrorKind::KeyChanged`]) and the change is recorded for
//!    the users that already have a pin.
//! 3. **The grant.** The sealed VK, CAK and CKs are opened with the user's key
//!    pair and each is checked against the commitments in the replayed log
//!    ([`ErrorKind::KeysMismatch`]). The member's role and scope come from
//!    the log, never from the server's copy of the grant.
//!
//! The verified log (its entries' bytes) and the checkpoint are cached in the
//! vault database's meta next to the cached grant, never synced, so a vault
//! unlocks offline with the same checks.
//!
//! # Legacy vaults (§6.2)
//!
//! A vault whose log is empty predates shared vaults. Its owner's device signs
//! and posts the genesis (key 1, the derived CAK as id 1) the first time it
//! opens the vault online; a `log_conflict` means another of the owner's
//! devices got there first, and its genesis is fetched and verified instead.
//! Only the owner can do this, and only the owner can have such a vault (the
//! server refuses `add` without a log). A non-owner who finds an empty log gets
//! a retryable [`ErrorKind::Invalid`] ("ask the owner to open it once"): the
//! vault can't be verified, so it isn't opened. The owner on a device that
//! doesn't have the vault yet (an attach) gets a retryable `Invalid` too ("open
//! it once on a device that already has it"): nothing but the vault's own
//! records on this device can vouch for the Vault Key the server hands out, so
//! no genesis is ever signed for a key only the server vouched for.
//!
//! # Pins
//!
//! `pins.json` sits beside `servers.json`, written atomically:
//!
//! ```text
//! { "version": 1, "accounts": { "<account id>": { "<user id>": {
//!     x25519, ed25519, verified, first_seen, username?, changed? } } } }
//! ```
//!
//! A top-level `recovery` object maps each account id to the server
//! recovery key pinned for it (`{ x25519, ed25519 }`), on first sight and
//! moved only along signed successors (see [`crate::server_recovery`]).
//!
//! `changed` holds the keys last seen when they differ from the pinned ones
//! and is cleared when the pinned keys are seen again. Nothing here re-pins a
//! changed user: the fix is to remove and re-add them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use halo_core_store::VaultKeys;
use halo_core_vault::{
    commit_cak, commit_credential_key, commit_vault_key, derive_cak, open_cak, open_credential_key,
    open_vault_key, seal_cak, seal_vault_key, UserKeyPair, VaultKey, CAK_DERIVED_KEY_ID,
};
use halo_server_api::{
    AppendLogRequest, Blob, CreateVaultRequest, ErrorCode, Grant, Role as WireRole,
    Scope as WireScope, VaultSummary,
};
use halo_vault_log::{
    check_checkpoint, follow_successors, genesis_entry, replay, Checkpoint, EntryBody, LogEntry,
    LogError, LogState, PublicKeys, Role, Scope, RECOVERY_SIGNER,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::HaloCore;
use crate::server_account::{from_client, ServerAccount};
use crate::KeyTrust;

/// Meta key: the verified log, each entry as `len (u32 BE) ‖ bytes`.
pub(crate) const META_SERVER_LOG: &str = "server_log";
/// Meta key: the newest verified entry, `seq (u64 BE) ‖ hash (32)`.
pub(crate) const META_SERVER_CHECKPOINT: &str = "server_checkpoint";

/// The CAK generation of a new server vault (1 is the derived one).
pub(crate) const NEW_CAK_KEY_ID: u32 = 2;
/// The VK generation of a new server vault.
pub(crate) const FIRST_KEY_ID: u32 = 1;

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

// --- pins ------------------------------------------------------------------------

const PINS_FILE: &str = "pins.json";
const PINS_VERSION: u32 = 1;

/// Serializes read-modify-write cycles on `pins.json` (every account shares it).
static PINS_LOCK: Mutex<()> = Mutex::new(());

/// A user's public keys as pinned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PinKeys {
    pub x25519: Blob,
    pub ed25519: Blob,
}

impl PinKeys {
    fn of(keys: &PublicKeys) -> Self {
        PinKeys {
            x25519: Blob(keys.x25519.to_vec()),
            ed25519: Blob(keys.ed25519.to_vec()),
        }
    }

    /// The pinned keys, or `Corrupt` when they aren't 32 bytes each.
    fn to_public(&self) -> Result<PublicKeys, HaloError> {
        Ok(PublicKeys {
            x25519: self.x25519.as_bytes().try_into().map_err(|_| damaged())?,
            ed25519: self.ed25519.as_bytes().try_into().map_err(|_| damaged())?,
        })
    }

    fn matches(&self, keys: &PublicKeys) -> bool {
        self.x25519.as_bytes() == keys.x25519 && self.ed25519.as_bytes() == keys.ed25519
    }
}

/// One pinned user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pin {
    pub x25519: Blob,
    pub ed25519: Blob,
    /// Compared in person or by QR (set by the members screen).
    #[serde(default)]
    pub verified: bool,
    /// Unix seconds.
    pub first_seen: i64,
    /// For messages; learned from `GET /members` or `GET /users`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The keys last seen when they differ from the pinned ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<PinKeys>,
}

/// What a pin says about keys just seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinCheck {
    /// First sight: pinned now.
    New,
    /// The pinned keys.
    Match,
    /// Other keys than the pinned ones.
    Changed,
}

/// What [`PinStore::set_verified`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetVerified {
    Done,
    /// This device has no pin for the user.
    NoPin,
    /// The user's keys changed since they were pinned.
    Changed,
}

#[derive(Serialize, Deserialize)]
struct PinsFile {
    version: u32,
    #[serde(default)]
    accounts: BTreeMap<String, BTreeMap<Uuid, Pin>>,
    /// Each account's pinned server recovery key (spec 2026-11-11 §3.3).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    recovery: BTreeMap<String, PinKeys>,
}

/// The pins of one server account (a view of the shared `pins.json`).
#[derive(Debug, Clone)]
pub(crate) struct PinStore {
    path: PathBuf,
    account_id: String,
}

fn damaged() -> HaloError {
    HaloError::new(
        ErrorKind::Corrupt,
        "Halo's list of pinned member keys is damaged.",
        false,
    )
}

impl PinStore {
    pub(crate) fn new(root: &Path, account_id: &str) -> Self {
        PinStore {
            path: root.join(PINS_FILE),
            account_id: account_id.to_owned(),
        }
    }

    fn read(&self) -> Result<PinsFile, HaloError> {
        let bytes = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(PinsFile {
                    version: PINS_VERSION,
                    accounts: BTreeMap::new(),
                    recovery: BTreeMap::new(),
                })
            }
            Err(e) => return Err(HaloError::io(e)),
        };
        let file: PinsFile = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        if file.version > PINS_VERSION {
            return Err(HaloError::new(
                ErrorKind::Corrupt,
                "Halo's list of pinned member keys is from a newer version of Halo.",
                false,
            ));
        }
        Ok(file)
    }

    /// Atomic write: temp file, fsync, rename.
    fn write(&self, file: &PinsFile) -> Result<(), HaloError> {
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|_| HaloError::unexpected("Couldn't save the pinned member keys."))?;
        let tmp = self.path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            fs::rename(&tmp, &self.path)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            HaloError::io(e)
        })
    }

    /// Pins each user on first sight and compares the rest, in one write.
    /// `names` fills in usernames that aren't known yet. A user whose keys
    /// differ keeps their pin and gets `changed`; when the pinned keys are
    /// seen again `changed` is cleared.
    pub(crate) fn observe_all(
        &self,
        seen: &BTreeMap<Uuid, PublicKeys>,
        names: &HashMap<Uuid, String>,
    ) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        let pins = file.accounts.entry(self.account_id.clone()).or_default();
        let mut dirty = false;
        let mut out = BTreeMap::new();
        for (user, keys) in seen {
            let check = match pins.get_mut(user) {
                None => {
                    pins.insert(
                        *user,
                        Pin {
                            x25519: Blob(keys.x25519.to_vec()),
                            ed25519: Blob(keys.ed25519.to_vec()),
                            verified: false,
                            first_seen: now_secs(),
                            username: names.get(user).cloned(),
                            changed: None,
                        },
                    );
                    dirty = true;
                    PinCheck::New
                }
                Some(pin) => {
                    let pinned = PinKeys {
                        x25519: pin.x25519.clone(),
                        ed25519: pin.ed25519.clone(),
                    };
                    let check = if pinned.matches(keys) {
                        if pin.changed.take().is_some() {
                            dirty = true;
                        }
                        PinCheck::Match
                    } else {
                        let seen_now = PinKeys::of(keys);
                        if pin.changed.as_ref() != Some(&seen_now) {
                            pin.changed = Some(seen_now);
                            dirty = true;
                        }
                        PinCheck::Changed
                    };
                    if pin.username.is_none() {
                        if let Some(name) = names.get(user) {
                            pin.username = Some(name.clone());
                            dirty = true;
                        }
                    }
                    check
                }
            };
            out.insert(*user, check);
        }
        if dirty {
            self.write(&file)?;
        }
        Ok(out)
    }

    /// What [`Self::observe_all`] would find, writing nothing: a user with no
    /// pin is [`PinCheck::New`].
    pub(crate) fn peek(
        &self,
        seen: &BTreeMap<Uuid, PublicKeys>,
    ) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.read()?;
        let pins = file.accounts.get(&self.account_id);
        Ok(seen
            .iter()
            .map(|(user, keys)| {
                let check = match pins.and_then(|p| p.get(user)) {
                    None => PinCheck::New,
                    Some(pin) => {
                        let pinned = PinKeys {
                            x25519: pin.x25519.clone(),
                            ed25519: pin.ed25519.clone(),
                        };
                        if pinned.matches(keys) {
                            PinCheck::Match
                        } else {
                            PinCheck::Changed
                        }
                    }
                };
                (*user, check)
            })
            .collect())
    }

    pub(crate) fn get(&self, user: Uuid) -> Result<Option<Pin>, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self
            .read()?
            .accounts
            .get(&self.account_id)
            .and_then(|pins| pins.get(&user).cloned()))
    }

    /// Marks a pinned user as verified (or not). Nothing changes for a user
    /// with no pin, or whose keys changed: they can't be verified, only
    /// removed and added again.
    pub(crate) fn set_verified(
        &self,
        user: Uuid,
        verified: bool,
    ) -> Result<SetVerified, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        let Some(pin) = file
            .accounts
            .get_mut(&self.account_id)
            .and_then(|pins| pins.get_mut(&user))
        else {
            return Ok(SetVerified::NoPin);
        };
        if pin.changed.is_some() {
            return Ok(SetVerified::Changed);
        }
        if pin.verified != verified {
            pin.verified = verified;
            self.write(&file)?;
        }
        Ok(SetVerified::Done)
    }

    /// The server recovery key this device pinned for the account, if any.
    pub(crate) fn recovery_pin(&self) -> Result<Option<PublicKeys>, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.read()?
            .recovery
            .get(&self.account_id)
            .map(PinKeys::to_public)
            .transpose()
    }

    /// Pins the server recovery key on first sight: [`PinCheck::New`] when
    /// pinned now, [`PinCheck::Match`] when it is the pinned key, and
    /// [`PinCheck::Changed`] (nothing written) when another key is pinned.
    pub(crate) fn pin_recovery(&self, keys: &PublicKeys) -> Result<PinCheck, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        match file.recovery.get(&self.account_id) {
            Some(pin) if pin.matches(keys) => Ok(PinCheck::Match),
            Some(_) => Ok(PinCheck::Changed),
            None => {
                file.recovery
                    .insert(self.account_id.clone(), PinKeys::of(keys));
                self.write(&file)?;
                Ok(PinCheck::New)
            }
        }
    }

    /// Replaces the pinned server recovery key: the caller has checked that
    /// `keys` follow the pin through signed successors, or created them.
    pub(crate) fn move_recovery_pin(&self, keys: &PublicKeys) -> Result<(), HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        if file
            .recovery
            .get(&self.account_id)
            .is_some_and(|pin| pin.matches(keys))
        {
            return Ok(());
        }
        file.recovery
            .insert(self.account_id.clone(), PinKeys::of(keys));
        self.write(&file)
    }

    /// True when some of `users` have no pin yet, or a pin without a username.
    fn lacks_names(&self, users: &BTreeSet<Uuid>) -> Result<bool, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.read()?;
        let pins = file.accounts.get(&self.account_id);
        Ok(users.iter().any(|u| {
            pins.and_then(|p| p.get(u))
                .is_none_or(|pin| pin.username.is_none())
        }))
    }
}

// --- the cached log --------------------------------------------------------------

/// What a vault database holds of the trust state (`None`/empty before the
/// first verified open).
#[derive(Debug, Default)]
pub(crate) struct StoredTrust {
    /// The grant as the server last gave it (`None` for a slice 2 cache,
    /// which held the bare sealed vault key).
    pub grant: Option<Grant>,
    /// The verified log, entries `0..=head`.
    pub log: Vec<LogEntry>,
    pub checkpoint: Option<Checkpoint>,
}

impl StoredTrust {
    /// The log entries, if they are a gap-free log from the genesis.
    fn contiguous_log(&self) -> &[LogEntry] {
        let ok = self
            .log
            .iter()
            .enumerate()
            .all(|(i, e)| e.seq() == i as u64);
        if ok {
            &self.log
        } else {
            &[]
        }
    }
}

/// A verified grant and log, to be cached.
#[derive(Debug, Clone)]
pub(crate) struct TrustCache {
    pub grant: Grant,
    pub log: Vec<LogEntry>,
}

pub(crate) fn encode_log(entries: &[LogEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        let bytes = entry.to_bytes();
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

pub(crate) fn decode_log(mut bytes: &[u8]) -> Option<Vec<LogEntry>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let len = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let body = bytes.get(4..4 + len)?;
        out.push(LogEntry::from_bytes(body).ok()?);
        bytes = &bytes[4 + len..];
    }
    Some(out)
}

pub(crate) fn encode_checkpoint(cp: &Checkpoint) -> Vec<u8> {
    let mut out = cp.seq.to_be_bytes().to_vec();
    out.extend_from_slice(&cp.hash);
    out
}

pub(crate) fn decode_checkpoint(bytes: &[u8]) -> Option<Checkpoint> {
    if bytes.len() != 40 {
        return None;
    }
    Some(Checkpoint {
        seq: u64::from_be_bytes(bytes[..8].try_into().ok()?),
        hash: bytes[8..].try_into().ok()?,
    })
}

pub(crate) fn head_of(log: &[LogEntry]) -> Option<Checkpoint> {
    log.last().map(|e| Checkpoint {
        seq: e.seq(),
        hash: e.hash(),
    })
}

// --- verification ----------------------------------------------------------------

/// A log and grant that passed every check. `state`, `role` and `scope` are
/// read by the members and access calls that build on this (tests only today).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Verified {
    pub state: LogState,
    /// What the grant opens: the VK, and by the member's scope in the log the
    /// CAK or the CKs, plus the Personal Key, derived on this device from the
    /// key pair (a server never supplies it).
    pub keys: VaultKeys,
    pub role: Role,
    pub scope: Scope,
}

fn log_error(e: LogError) -> HaloError {
    match e {
        LogError::UnsupportedVersion => HaloError::new(
            ErrorKind::UpdateRequired,
            "Update Halo to open this vault.",
            false,
        ),
        _ => HaloError::log_mismatch(),
    }
}

/// The newest keys each user has in the log, and every user who signed. The
/// recovery signer ([`RECOVERY_SIGNER`]) is no user: replay checks its
/// signatures against the logged recovery key, and it has no pin.
fn keys_in_log(entries: &[LogEntry]) -> (BTreeMap<Uuid, PublicKeys>, BTreeSet<Uuid>) {
    let mut keys = BTreeMap::new();
    let mut signers = BTreeSet::new();
    for entry in entries {
        if entry.signer() != RECOVERY_SIGNER {
            signers.insert(entry.signer());
        }
        match entry.body() {
            EntryBody::Genesis {
                creator, keys: k, ..
            } => {
                keys.insert(*creator, *k);
            }
            EntryBody::Add { user, keys: k, .. } => {
                keys.insert(*user, *k);
            }
            _ => {}
        }
    }
    (keys, signers)
}

/// Whose vault is being opened, and where their pins are.
#[derive(Clone, Copy)]
pub(crate) struct Who<'a> {
    pub vault: Uuid,
    pub user: Uuid,
    pub me: &'a UserKeyPair,
    pub pins: &'a PinStore,
}

/// Every check of an open, offline: replay, checkpoint, pins, grant.
/// `names` are usernames to store with new pins.
pub(crate) fn verify(
    who: &Who<'_>,
    entries: &[LogEntry],
    checkpoint: Option<Checkpoint>,
    grant: &Grant,
    names: &HashMap<Uuid, String>,
) -> Result<Verified, HaloError> {
    let Who {
        vault,
        user,
        me,
        pins,
    } = *who;
    let state = replay(vault, entries).map_err(log_error)?;
    if let Some(cp) = checkpoint {
        check_checkpoint(entries, cp).map_err(|_| HaloError::log_mismatch())?;
    }

    let (seen, signers) = keys_in_log(entries);
    let checks = pins.peek(&seen)?;
    let blocking = checks
        .iter()
        .find(|(u, c)| **c == PinCheck::Changed && signers.contains(u))
        .map(|(u, _)| *u);
    if let Some(changed) = blocking {
        // The warning is kept (those users already have a pin); nobody is
        // pinned from a log that isn't accepted.
        let known: BTreeMap<Uuid, PublicKeys> = checks
            .iter()
            .filter(|(_, c)| **c == PinCheck::Changed)
            .map(|(u, _)| (*u, seen[u]))
            .collect();
        pins.observe_all(&known, names)?;
        let name = pins
            .get(changed)?
            .and_then(|p| p.username)
            .or_else(|| names.get(&changed).cloned())
            .unwrap_or_else(|| format!("A member ({changed})"));
        return Err(HaloError::key_changed(&name));
    }

    let member = state.member(user).ok_or_else(HaloError::log_mismatch)?;
    let mine = me.public();
    if member.keys.x25519 != mine.x25519 || member.keys.ed25519 != mine.ed25519 {
        // The log lists this user under other keys than the key pair on hand.
        return Err(HaloError::new(
            ErrorKind::WrongVaultKey,
            "Your server key doesn't open this vault.",
            false,
        ));
    }
    let keys = open_grant(vault, user, me, &state, member, grant)?;
    // Everything checked out: only now are the log's members pinned (first
    // sight) or compared and flagged (a non-signer whose key changed).
    pins.observe_all(&seen, names)?;
    // The recovery key a Manager signed in is pinned on first sight
    // (spec 2026-11-11 §3.3) when the server's own key couldn't be pinned
    // first (`fetch_trust` asks for it online). A member accepts another key
    // than the pin: the Manager vouched for it, and Managers check it before
    // writing.
    if let Some(recovery) = &state.recovery {
        pins.pin_recovery(recovery)?;
    }
    Ok(Verified {
        role: member.role,
        scope: member.scope.clone(),
        keys,
        state,
    })
}

/// Opens `grant` and accepts each key only if it matches the log's commitment.
fn open_grant(
    vault: Uuid,
    user: Uuid,
    me: &UserKeyPair,
    state: &LogState,
    member: &halo_vault_log::Member,
    grant: &Grant,
) -> Result<VaultKeys, HaloError> {
    if grant.key_id != state.key_id {
        return Err(HaloError::keys_mismatch());
    }
    let vk = open_vault_key(me, vault, user, grant.wrapped_vk.as_bytes()).map_err(|_| {
        HaloError::new(
            ErrorKind::WrongVaultKey,
            "Your server key doesn't open this vault.",
            false,
        )
    })?;
    if commit_vault_key(&vk, vault, state.key_id) != state.vk_commit {
        return Err(HaloError::keys_mismatch());
    }
    let mut keys = VaultKeys::new(vk, state.key_id);

    match &member.scope {
        Scope::All => {
            let cak = if state.cak_key_id == CAK_DERIVED_KEY_ID {
                derive_cak(&keys.vk, vault)
            } else {
                if grant.cak_key_id != state.cak_key_id {
                    return Err(HaloError::keys_mismatch());
                }
                let sealed = grant
                    .wrapped_cak
                    .as_ref()
                    .ok_or_else(HaloError::keys_mismatch)?;
                open_cak(me, vault, user, sealed.as_bytes())
                    .map_err(|_| HaloError::keys_mismatch())?
            };
            if commit_cak(&cak, vault, state.cak_key_id) != state.cak_commit {
                return Err(HaloError::keys_mismatch());
            }
            keys = keys.with_cak(state.cak_key_id, cak);
        }
        Scope::Selected(ids) => {
            // Exactly the chosen credentials' keys, each as committed.
            if grant.wrapped_cks.len() != ids.len() {
                return Err(HaloError::keys_mismatch());
            }
            let mut cks = HashMap::new();
            for id in ids {
                let sealed = grant
                    .wrapped_cks
                    .iter()
                    .find(|s| s.credential_id == *id)
                    .ok_or_else(HaloError::keys_mismatch)?;
                let ck = open_credential_key(me, vault, user, *id, sealed.sealed.as_bytes())
                    .map_err(|_| HaloError::keys_mismatch())?;
                let committed = member
                    .ck_commits
                    .iter()
                    .find(|c| c.credential_id == *id)
                    .ok_or_else(HaloError::keys_mismatch)?;
                if commit_credential_key(&ck, vault, *id) != committed.commitment {
                    return Err(HaloError::keys_mismatch());
                }
                cks.insert(*id, ck);
            }
            keys = keys.with_cks(cks);
        }
        Scope::None => {}
    }

    // The Personal Key is derived here, from this member's own key pair.
    Ok(keys.with_pk(me.personal_key(vault, user)))
}

/// True for the failures that must refuse a vault rather than fall back to
/// what this device cached (a network or sign-in problem does fall back).
pub(crate) fn refuses_vault(e: &HaloError) -> bool {
    matches!(
        e.kind(),
        ErrorKind::KeyChanged
            | ErrorKind::MemberLogMismatch
            | ErrorKind::KeysMismatch
            | ErrorKind::WrongVaultKey
            | ErrorKind::Corrupt
            | ErrorKind::UpdateRequired
    )
}

// --- a new vault -----------------------------------------------------------------

/// What creating a server vault sends and caches.
pub(crate) struct NewServerVault {
    pub request: CreateVaultRequest,
    /// The creator's grant and the one-entry log, as the server will serve them.
    pub cache: TrustCache,
}

/// A new server vault: a genesis signed by `me` committing to `vk` (key 1) and
/// the random `cak` (CAK key 2), and both keys sealed to the creator.
pub(crate) fn new_server_vault(
    me: &UserKeyPair,
    user: Uuid,
    vault: Uuid,
    vk: &VaultKey,
    cak: &VaultKey,
) -> Result<NewServerVault, HaloError> {
    let public = me.public();
    let wrapped_vk = seal_vault_key(&public, vault, user, vk).map_err(HaloError::from_vault)?;
    let wrapped_cak = seal_cak(&public, vault, user, cak).map_err(HaloError::from_vault)?;
    let genesis = sign_genesis(
        me,
        vault,
        user,
        commit_vault_key(vk, vault, FIRST_KEY_ID),
        NEW_CAK_KEY_ID,
        commit_cak(cak, vault, NEW_CAK_KEY_ID),
    )?;
    let grant = Grant {
        role: WireRole::Manager,
        scope: WireScope::All,
        key_id: FIRST_KEY_ID,
        cak_key_id: NEW_CAK_KEY_ID,
        wrapped_vk: Blob(wrapped_vk.clone()),
        wrapped_cak: Some(Blob(wrapped_cak.clone())),
        wrapped_cks: Vec::new(),
    };
    Ok(NewServerVault {
        request: CreateVaultRequest {
            id: vault,
            genesis: Blob(genesis.to_bytes().to_vec()),
            wrapped_vk: Blob(wrapped_vk),
            wrapped_cak: Blob(wrapped_cak),
        },
        cache: TrustCache {
            grant,
            log: vec![genesis],
        },
    })
}

fn sign_genesis(
    me: &UserKeyPair,
    vault: Uuid,
    user: Uuid,
    vk_commit: [u8; 32],
    cak_key_id: u32,
    cak_commit: [u8; 32],
) -> Result<LogEntry, HaloError> {
    let public = me.public();
    let unsigned = genesis_entry(
        vault,
        now_secs(),
        user,
        PublicKeys {
            x25519: public.x25519,
            ed25519: public.ed25519,
        },
        FIRST_KEY_ID,
        vk_commit,
        cak_key_id,
        cak_commit,
    );
    let sign_failed = |e: LogError| {
        HaloError::invalid(&format!("Couldn't build the vault's membership log: {e}"))
    };
    let message = unsigned.signing_message().map_err(sign_failed)?;
    unsigned.into_signed(me.sign(&message)).map_err(sign_failed)
}

// --- fetching ----------------------------------------------------------------------

/// A fetched, verified vault, ready to cache and open.
pub(crate) struct Fetched {
    pub verified: Verified,
    pub cache: TrustCache,
}

pub(crate) fn decode_entries(blobs: Vec<Blob>) -> Result<Vec<LogEntry>, HaloError> {
    blobs
        .into_iter()
        .map(|b| LogEntry::from_bytes(b.as_bytes()).map_err(log_error))
        .collect()
}

/// Who signed the newest `add` or `change` of `me` in a vault's log, for "Shared by":
/// `log` is the unverified entries, or `None` when they couldn't be fetched (then the
/// vault's creator, the one name the server's summary gives). Entries that don't decode
/// say nothing (`None`), and a log without an entry for `me` falls back to the creator.
pub(crate) fn pick_sharer(me: Uuid, owner: Uuid, log: Option<Vec<Blob>>) -> Option<Uuid> {
    use halo_vault_log::EntryBody;
    let Some(blobs) = log else {
        return Some(owner);
    };
    let entries = decode_entries(blobs).ok()?;
    Some(
        entries
            .iter()
            .rev()
            .find(|e| {
                matches!(e.body(),
                    EntryBody::Add { user, .. } | EntryBody::Change { user, .. } if *user == me)
            })
            .map_or(owner, |e| e.signer()),
    )
}

impl ServerAccount {
    /// Who shared `vault` with `me`, for the "Vault from <host>" list, from the server's
    /// member list and unverified log: `(name, user id, trust)`. Display data only, so the
    /// trust is `Some(KeyChanged)` when this device's pin of that person shows a change and
    /// `None` otherwise: nothing may look verified before the vault's log has been checked.
    /// A name this device pinned wins over the server's. Best effort: any failure is `None`.
    pub(crate) fn sharer_of(
        &self,
        vault: Uuid,
        owner: Uuid,
        me: Uuid,
    ) -> Option<(String, Uuid, Option<KeyTrust>)> {
        let members = self
            .call(|api, access| async move { api.members(&access, vault).await })
            .ok()?;
        let log = self
            .call(|api, access| async move { api.log(&access, vault, None).await })
            .ok()
            .map(|log| log.entries);
        let signer = pick_sharer(me, owner, log)?;
        let pin = self.pins().ok()?.get(signer).ok()?;
        let name = pin
            .as_ref()
            .and_then(|p| p.username.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| {
                members
                    .members
                    .iter()
                    .find(|m| m.user_id == signer)
                    .map(|m| m.username.clone())
                    .filter(|n| !n.is_empty())
            })?;
        let trust = match crate::server_members::trust_of(pin.as_ref()) {
            KeyTrust::KeyChanged => Some(KeyTrust::KeyChanged),
            KeyTrust::New | KeyTrust::Verified => None,
        };
        Some((name, signer, trust))
    }

    pub(crate) fn pins(&self) -> Result<PinStore, HaloError> {
        Ok(PinStore::new(self.registry()?.root(), &self.account_id()))
    }

    pub(crate) fn vault_summary(&self, vault: Uuid) -> Result<VaultSummary, HaloError> {
        self.call(|api, access| async move { api.vaults(&access).await })?
            .vaults
            .into_iter()
            .find(|v| v.id == vault)
            .ok_or_else(HaloError::not_found)
    }

    /// The server's log merged with `stored`'s verified one. Asks from the
    /// last verified entry itself, which the server must still serve
    /// unchanged: a missing or different entry is a rollback or a fork.
    fn fetch_log(&self, vault: Uuid, stored: &StoredTrust) -> Result<Vec<LogEntry>, HaloError> {
        let base = stored.contiguous_log();
        let after = base.last().and_then(|e| e.seq().checked_sub(1));
        let reply = self.call(|api, access| async move { api.log(&access, vault, after).await })?;
        let fetched = decode_entries(reply.entries)?;
        let Some(last) = base.last() else {
            return Ok(fetched);
        };
        match fetched.first() {
            Some(first) if first.seq() == last.seq() && first.hash() == last.hash() => {
                let mut merged = base[..base.len() - 1].to_vec();
                merged.extend(fetched);
                Ok(merged)
            }
            _ => Err(HaloError::log_mismatch()),
        }
    }

    /// Before a log naming a recovery key is verified on a device with no
    /// recovery pin: the pin comes from the server's own key
    /// (`GET /recovery/key`), the one a Manager would check, rather than from
    /// whatever key the log names, but only when the vault's key is that key
    /// or the server's successor chain leads from it to that key. A server
    /// serving a key the vault's doesn't lead to (an older one, say) pins
    /// nothing here: `verify` then pins the key the verified log names, as it
    /// does offline. Best effort.
    fn pin_recovery_key_first(
        &self,
        entries: &[LogEntry],
        pins: &PinStore,
    ) -> Result<(), HaloError> {
        let names_one = entries
            .iter()
            .any(|e| matches!(e.body(), EntryBody::RecoveryOn { .. }));
        if !names_one || pins.recovery_pin()?.is_some() {
            return Ok(());
        }
        let Some(first) = entries.first() else {
            return Ok(());
        };
        // Unverified yet: a log that doesn't replay is refused by `verify`.
        let Ok(state) = replay(first.vault_id(), entries) else {
            return Ok(());
        };
        let Ok(Some((served, chain))) = crate::server_recovery::fetch_server_key(self) else {
            return Ok(());
        };
        let consistent = match state.recovery {
            None => true,
            Some(logged) => {
                logged == served || follow_successors(&logged, &chain).ok() == Some(served)
            }
        };
        if consistent {
            crate::server_recovery::check_pin(pins, &served, &chain)?;
        }
        Ok(())
    }

    /// Usernames for users the pins don't name yet (best effort).
    fn member_names(
        &self,
        vault: Uuid,
        entries: &[LogEntry],
        pins: &PinStore,
    ) -> HashMap<Uuid, String> {
        let (seen, _) = keys_in_log(entries);
        let users: BTreeSet<Uuid> = seen.keys().copied().collect();
        if !pins.lacks_names(&users).unwrap_or(false) {
            return HashMap::new();
        }
        self.call(|api, access| async move { api.members(&access, vault).await })
            .map(|m| {
                m.members
                    .into_iter()
                    .filter(|m| !m.username.is_empty())
                    .map(|m| (m.user_id, m.username))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Legacy vault (§6.2): the owner signs and posts the genesis for the VK
    /// the server hands out (checked against the vault's own data first) and
    /// the derived CAK. Returns the log, which is another device's genesis on
    /// a `log_conflict`.
    pub(crate) fn start_log(
        &self,
        vault: Uuid,
        summary: &VaultSummary,
        core: Option<&HaloCore>,
        me: &UserKeyPair,
    ) -> Result<Vec<LogEntry>, HaloError> {
        let user = self.user_id();
        if summary.owner_id != user {
            return Err(HaloError::new(
                ErrorKind::Invalid,
                "This vault's member list isn't set up yet. Ask its owner to open it once.",
                true,
            ));
        }
        let grant = &summary.grant;
        let wrong_key = || {
            HaloError::new(
                ErrorKind::WrongVaultKey,
                "Your server key doesn't open this vault.",
                false,
            )
        };
        let vk = open_vault_key(me, vault, user, grant.wrapped_vk.as_bytes())
            .map_err(|_| wrong_key())?;
        // Nothing signed vouches for this key yet: only a device that already
        // has the vault can check it against the vault's own data. A device
        // that is attaching can't, and the first page of records proves
        // nothing (a server can filter it or leave it empty), so it never
        // signs a genesis for a key only the server vouched for.
        let Some(core) = core else {
            return Err(HaloError::new(
                ErrorKind::Invalid,
                "Open this vault once on a device that already has it, then try again.",
                true,
            ));
        };
        core.verify_vault_key(&vk).map_err(|_| wrong_key())?;
        if grant.key_id != FIRST_KEY_ID {
            return Err(HaloError::keys_mismatch());
        }
        let derived = derive_cak(&vk, vault);
        let genesis = sign_genesis(
            me,
            vault,
            user,
            commit_vault_key(&vk, vault, FIRST_KEY_ID),
            CAK_DERIVED_KEY_ID,
            commit_cak(&derived, vault, CAK_DERIVED_KEY_ID),
        )?;
        let request = AppendLogRequest {
            escrow: None,
            entry: Blob(genesis.to_bytes().to_vec()),
            grant: None,
        };
        let posted = self.call_raw(|api, access| {
            let request = request.clone();
            async move { api.append_log(&access, vault, &request).await }
        })?;
        match posted {
            Ok(_) => Ok(vec![genesis]),
            Err(e) if e.code() == Some(ErrorCode::LogConflict) => {
                let reply =
                    self.call(|api, access| async move { api.log(&access, vault, None).await })?;
                let entries = decode_entries(reply.entries)?;
                if entries.is_empty() {
                    return Err(HaloError::unexpected(
                        "The server's member list for this vault is changing. Try again.",
                    ));
                }
                Ok(entries)
            }
            Err(e) => Err(from_client(e, &self.host())),
        }
    }

    /// Fetches the vault's grant and log, verifies them against `stored`
    /// (the checkpoint and the cached log) and the pins, and returns what to
    /// cache. Posts the genesis of a legacy vault we own. `core` is the vault
    /// when it exists on this device. Nothing is written to the vault here.
    pub(crate) fn fetch_trust(
        &self,
        vault: Uuid,
        stored: &StoredTrust,
        core: Option<&HaloCore>,
        me: &UserKeyPair,
    ) -> Result<Fetched, HaloError> {
        let user = self.user_id();
        let pins = self.pins()?;
        let mut mismatch = None;
        // The log and the grant are read in two requests; a rotation between
        // them shows as a key id mismatch, which a second read settles.
        for _ in 0..2 {
            let summary = self.vault_summary(vault)?;
            let mut entries = self.fetch_log(vault, stored)?;
            if entries.is_empty() {
                entries = self.start_log(vault, &summary, core, me)?;
            }
            self.pin_recovery_key_first(&entries, &pins)?;
            let names = self.member_names(vault, &entries, &pins);
            let who = Who {
                vault,
                user,
                me,
                pins: &pins,
            };
            match verify(&who, &entries, stored.checkpoint, &summary.grant, &names) {
                Ok(verified) => {
                    return Ok(Fetched {
                        verified,
                        cache: TrustCache {
                            grant: summary.grant,
                            log: entries,
                        },
                    })
                }
                Err(e) if e.kind() == ErrorKind::KeysMismatch => mismatch = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(mismatch.unwrap_or_else(HaloError::keys_mismatch))
    }
}

/// A creator's keys and cache for a vault, for tests that need a server
/// vault without a server.
#[cfg(test)]
pub(crate) fn test_vault(me: &UserKeyPair, user: Uuid, vault: Uuid) -> (VaultKeys, TrustCache) {
    let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
    let new = new_server_vault(me, user, vault, &vk, &cak).unwrap();
    (
        VaultKeys::new(vk, FIRST_KEY_ID).with_cak(NEW_CAK_KEY_ID, cak),
        new.cache,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: u8) -> PublicKeys {
        PublicKeys {
            x25519: [n; 32],
            ed25519: [n + 1; 32],
        }
    }

    #[test]
    fn the_recovery_pin_is_made_once_and_moved_only_on_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = PinStore::new(dir.path(), "acct");
        let other = PinStore::new(dir.path(), "other");
        assert_eq!(store.recovery_pin().unwrap(), None);
        assert_eq!(store.pin_recovery(&keys(1)).unwrap(), PinCheck::New);
        assert_eq!(store.pin_recovery(&keys(1)).unwrap(), PinCheck::Match);
        assert_eq!(store.pin_recovery(&keys(5)).unwrap(), PinCheck::Changed);
        assert_eq!(store.recovery_pin().unwrap(), Some(keys(1)));
        // Per account, and beside the member pins.
        assert_eq!(other.recovery_pin().unwrap(), None);
        let user = Uuid::new_v4();
        store
            .observe_all(&BTreeMap::from([(user, keys(7))]), &HashMap::new())
            .unwrap();
        store.move_recovery_pin(&keys(5)).unwrap();
        assert_eq!(store.recovery_pin().unwrap(), Some(keys(5)));
        assert!(store.get(user).unwrap().is_some());
        // A file without recovery pins still reads.
        let raw = fs::read_to_string(dir.path().join(PINS_FILE)).unwrap();
        assert!(raw.contains("\"recovery\""));
        fs::write(dir.path().join(PINS_FILE), r#"{"version":1,"accounts":{}}"#).unwrap();
        assert_eq!(store.recovery_pin().unwrap(), None);
    }

    #[test]
    fn pins_are_made_on_first_sight_and_a_mismatch_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = PinStore::new(dir.path(), "acct");
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let seen = BTreeMap::from([(a, keys(1)), (b, keys(3))]);
        let names = HashMap::from([(a, "ada".to_owned())]);
        let first = store.observe_all(&seen, &names).unwrap();
        assert_eq!(first[&a], PinCheck::New);
        assert_eq!(
            store.get(a).unwrap().unwrap().username.as_deref(),
            Some("ada")
        );
        assert!(!store.get(a).unwrap().unwrap().verified);
        assert_eq!(store.get(b).unwrap().unwrap().username, None);
        // Same keys: a match, and a name arrives later.
        let names = HashMap::from([(b, "bea".to_owned())]);
        let again = store.observe_all(&seen, &names).unwrap();
        assert_eq!(again[&a], PinCheck::Match);
        assert_eq!(
            store.get(b).unwrap().unwrap().username.as_deref(),
            Some("bea")
        );
        // Other keys: changed, stored, pin kept; the pinned keys clear it.
        let other = BTreeMap::from([(a, keys(9))]);
        assert_eq!(
            store.observe_all(&other, &HashMap::new()).unwrap()[&a],
            PinCheck::Changed
        );
        let pin = store.get(a).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), &[1; 32]);
        assert_eq!(pin.changed, Some(PinKeys::of(&keys(9))));
        assert_eq!(
            store.observe_all(&seen, &HashMap::new()).unwrap()[&a],
            PinCheck::Match
        );
        assert_eq!(store.get(a).unwrap().unwrap().changed, None);
        // Pins are per account and the file is readable JSON.
        let other_account = PinStore::new(dir.path(), "other");
        assert_eq!(other_account.get(a).unwrap(), None);
        let text = fs::read_to_string(dir.path().join(PINS_FILE)).unwrap();
        assert!(text.contains("\"version\": 1") && text.contains("\"acct\""));
        assert!(!dir.path().join("pins.json.tmp").exists());
    }

    #[test]
    fn verified_is_set_only_on_an_unchanged_pin() {
        let dir = tempfile::tempdir().unwrap();
        let store = PinStore::new(dir.path(), "acct");
        let a = Uuid::new_v4();
        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::NoPin);
        let seen = BTreeMap::from([(a, keys(1))]);
        store.observe_all(&seen, &HashMap::new()).unwrap();
        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::Done);
        assert!(store.get(a).unwrap().unwrap().verified);
        // Seen again, it stays verified; other keys block any further marking.
        store.observe_all(&seen, &HashMap::new()).unwrap();
        assert!(store.get(a).unwrap().unwrap().verified);
        store
            .observe_all(&BTreeMap::from([(a, keys(9))]), &HashMap::new())
            .unwrap();
        assert_eq!(store.set_verified(a, true).unwrap(), SetVerified::Changed);
        assert_eq!(store.set_verified(a, false).unwrap(), SetVerified::Changed);
        store.observe_all(&seen, &HashMap::new()).unwrap();
        assert_eq!(store.set_verified(a, false).unwrap(), SetVerified::Done);
        assert!(!store.get(a).unwrap().unwrap().verified);
    }

    #[test]
    fn a_damaged_pins_file_is_refused_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(PINS_FILE), b"{ nope").unwrap();
        let store = PinStore::new(dir.path(), "acct");
        let err = store.get(Uuid::new_v4()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Corrupt);
        fs::write(dir.path().join(PINS_FILE), br#"{"version": 9}"#).unwrap();
        assert_eq!(
            store.get(Uuid::new_v4()).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
    }

    #[test]
    fn the_cached_log_and_checkpoint_round_trip() {
        let me = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let new = new_server_vault(
            &me,
            user,
            vault,
            &VaultKey::generate(),
            &VaultKey::generate(),
        )
        .unwrap();
        let bytes = encode_log(&new.cache.log);
        let back = decode_log(&bytes).unwrap();
        assert_eq!(back, new.cache.log);
        assert!(decode_log(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode_log(&[0, 0]).is_none());
        let cp = head_of(&back).unwrap();
        assert_eq!(decode_checkpoint(&encode_checkpoint(&cp)), Some(cp));
        assert_eq!(decode_checkpoint(&[1, 2, 3]), None);
    }

    /// The creator's own grant verifies, and each check has its error.
    #[test]
    fn verify_opens_the_creators_grant_and_refuses_each_kind_of_lie() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let me = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
        let new = new_server_vault(&me, user, vault, &vk, &cak).unwrap();
        let names = HashMap::new();
        let who = Who {
            vault,
            user,
            me: &me,
            pins: &pins,
        };
        let run =
            |grant: &Grant, cp: Option<Checkpoint>| verify(&who, &new.cache.log, cp, grant, &names);
        let ok = run(&new.cache.grant, None).unwrap();
        assert_eq!(
            (ok.state.key_id, ok.state.cak_key_id, ok.state.head_seq),
            (1, 2, 0)
        );
        assert_eq!(ok.keys.vk.as_bytes(), vk.as_bytes());
        assert_eq!(ok.keys.cak.as_ref().unwrap().0, 2);
        assert_eq!(ok.keys.cak.as_ref().unwrap().1.as_bytes(), cak.as_bytes());
        assert_eq!((ok.role, ok.scope), (Role::Manager, Scope::All));
        // The Personal Key is derived from the key pair, not read from the grant.
        let derived = me.personal_key(vault, user);
        assert_eq!(ok.keys.pk.as_ref().unwrap().as_bytes(), derived.as_bytes());
        // A grant of the old format, carrying a sealed Personal Key of the
        // server's choosing, parses with the field ignored.
        let mut old = serde_json::to_value(&new.cache.grant).unwrap();
        old["wrapped_pk"] = serde_json::json!("BA");
        let old: Grant = serde_json::from_value(old).unwrap();
        let ok = run(&old, None).unwrap();
        assert_eq!(ok.keys.pk.as_ref().unwrap().as_bytes(), derived.as_bytes());

        // A VK of the server's choosing, sealed correctly to the user.
        let mut swapped = new.cache.grant.clone();
        swapped.wrapped_vk =
            Blob(seal_vault_key(&me.public(), vault, user, &VaultKey::generate()).unwrap());
        assert_eq!(
            run(&swapped, None).err().unwrap().kind(),
            ErrorKind::KeysMismatch
        );
        // Likewise the CAK, a missing CAK, and the wrong key generation.
        let mut swapped = new.cache.grant.clone();
        swapped.wrapped_cak = Some(Blob(
            seal_cak(&me.public(), vault, user, &VaultKey::generate()).unwrap(),
        ));
        assert_eq!(
            run(&swapped, None).err().unwrap().kind(),
            ErrorKind::KeysMismatch
        );
        let mut missing = new.cache.grant.clone();
        missing.wrapped_cak = None;
        assert_eq!(
            run(&missing, None).err().unwrap().kind(),
            ErrorKind::KeysMismatch
        );
        let mut stale = new.cache.grant.clone();
        stale.key_id = 2;
        assert_eq!(
            run(&stale, None).err().unwrap().kind(),
            ErrorKind::KeysMismatch
        );
        // A grant sealed to someone else doesn't open at all.
        let mut foreign = new.cache.grant.clone();
        foreign.wrapped_vk =
            Blob(seal_vault_key(&UserKeyPair::generate().public(), vault, user, &vk).unwrap());
        assert_eq!(
            run(&foreign, None).err().unwrap().kind(),
            ErrorKind::WrongVaultKey
        );

        // Rollback and fork against a checkpoint.
        let head = head_of(&new.cache.log).unwrap();
        assert!(run(&new.cache.grant, Some(head)).is_ok());
        let ahead = Checkpoint {
            seq: 4,
            hash: [7; 32],
        };
        assert_eq!(
            run(&new.cache.grant, Some(ahead)).err().unwrap().kind(),
            ErrorKind::MemberLogMismatch
        );
        let forked = Checkpoint {
            seq: 0,
            hash: [7; 32],
        };
        assert_eq!(
            run(&new.cache.grant, Some(forked)).err().unwrap().kind(),
            ErrorKind::MemberLogMismatch
        );
        // Someone else's key pair isn't this log's member.
        let stranger = UserKeyPair::generate();
        let other = Who {
            me: &stranger,
            ..who
        };
        assert_eq!(
            verify(&other, &new.cache.log, None, &new.cache.grant, &names)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::WrongVaultKey
        );
        // An empty or foreign log.
        assert_eq!(
            verify(&who, &[], None, &new.cache.grant, &names)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::MemberLogMismatch
        );
        let elsewhere = Who {
            vault: Uuid::new_v4(),
            ..who
        };
        assert_eq!(
            verify(&elsewhere, &new.cache.log, None, &new.cache.grant, &names)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::MemberLogMismatch
        );
    }

    /// Nobody is pinned from a log that fails a check: a first-sight log
    /// whose commitments don't match the grant leaves `pins.json` alone.
    #[test]
    fn a_log_that_fails_verification_pins_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let me = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let new = new_server_vault(
            &me,
            user,
            vault,
            &VaultKey::generate(),
            &VaultKey::generate(),
        )
        .unwrap();
        let who = Who {
            vault,
            user,
            me: &me,
            pins: &pins,
        };
        let names = HashMap::from([(user, "ada".to_owned())]);
        // A VK the log doesn't commit to, sealed correctly.
        let mut bogus = new.cache.grant.clone();
        bogus.wrapped_vk =
            Blob(seal_vault_key(&me.public(), vault, user, &VaultKey::generate()).unwrap());
        let err = verify(&who, &new.cache.log, None, &bogus, &names)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::KeysMismatch);
        assert_eq!(pins.get(user).unwrap(), None);
        assert!(!dir.path().join(PINS_FILE).exists(), "nothing was written");
        // Other failures after the pin check used to pin too.
        let stranger = UserKeyPair::generate();
        let other = Who {
            me: &stranger,
            ..who
        };
        assert!(verify(&other, &new.cache.log, None, &new.cache.grant, &names).is_err());
        assert!(!dir.path().join(PINS_FILE).exists());
        // The good grant pins.
        verify(&who, &new.cache.log, None, &new.cache.grant, &names).unwrap();
        assert!(pins.get(user).unwrap().is_some());
    }

    #[test]
    fn a_changed_key_of_a_signer_closes_the_vault_naming_them() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let me = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let new = new_server_vault(
            &me,
            user,
            vault,
            &VaultKey::generate(),
            &VaultKey::generate(),
        )
        .unwrap();
        // This device pinned someone else's keys for that user id, named "ada".
        pins.observe_all(
            &BTreeMap::from([(user, keys(5))]),
            &HashMap::from([(user, "ada".to_owned())]),
        )
        .unwrap();
        let who = Who {
            vault,
            user,
            me: &me,
            pins: &pins,
        };
        let err = verify(
            &who,
            &new.cache.log,
            None,
            &new.cache.grant,
            &HashMap::new(),
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), ErrorKind::KeyChanged);
        assert!(err.to_string().contains("ada"), "{err}");
        // The warning is stored.
        assert!(pins.get(user).unwrap().unwrap().changed.is_some());
    }
}

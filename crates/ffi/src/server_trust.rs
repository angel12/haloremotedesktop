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
//! changed user on the server's word: the fix is to remove and re-add them.
//!
//! # Keys reset (spec 2026-11-11 §4.3)
//!
//! The one legitimate key change is a reset an admin approved. A pin moves
//! to the new keys ([`PinStore::move_pin`]: `verified` and `changed`
//! cleared, `keys_reset_at` and `reset_from` recorded, shown as "Keys reset
//! *date*") when
//!
//! - a verified log has a `recover` of the user, and the pin holds keys the
//!   log gave them before it (since their latest `add`): [`verify`] moves it
//!   once the whole open has verified, and a recovered member who signed
//!   later entries doesn't close the vault;
//! - outside vaults (search results, holder lists, group grants), the
//!   user's keys differ from the pin and the device has a recovery pin:
//!   `GET /users/{id}/key-reset` must serve a `key_reset` statement signed by
//!   that key, naming the pinned keys as old and the keys seen as new
//!   ([`ServerAccount::observe_people`]).
//!
//! A log that still names the keys a pin was moved from (the reset not yet
//! re-granted in that vault) is not a key change either: they were the
//! user's keys until the reset.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use halo_core_store::VaultKeys;
use halo_core_vault::{
    commit_cak, commit_credential_key, commit_vault_key, derive_cak, fingerprint, open_cak,
    open_credential_key, open_vault_key, seal_cak, seal_vault_key, Fingerprint, UserKeyPair,
    UserPublicKeys, VaultKey, CAK_DERIVED_KEY_ID,
};
use halo_server_api::{
    AppendLogRequest, Blob, CreateVaultRequest, ErrorCode, Grant, Role as WireRole,
    Scope as WireScope, VaultSummary,
};
use halo_vault_log::{
    check_checkpoint, follow_successors, genesis_entry, replay, Checkpoint, EntryBody, LogEntry,
    LogError, LogState, PublicKeys, Role, Scope, SignedKeyReset, SignedSuccessor, RECOVERY_SIGNER,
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
    /// When the pin last moved to keys an admin-approved reset gave the
    /// user (Unix seconds, as the `recover` or `key_reset` claims).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_reset_at: Option<i64>,
    /// The keys pinned before that move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_from: Option<PinKeys>,
}

impl Pin {
    fn matches(&self, keys: &PublicKeys) -> bool {
        self.x25519.as_bytes() == keys.x25519 && self.ed25519.as_bytes() == keys.ed25519
    }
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
                            keys_reset_at: None,
                            reset_from: None,
                        },
                    );
                    dirty = true;
                    PinCheck::New
                }
                Some(pin) => {
                    let check = if pin.matches(keys) {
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
                    Some(pin) if pin.matches(keys) => PinCheck::Match,
                    Some(_) => PinCheck::Changed,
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
    #[cfg(test)]
    pub(crate) fn set_verified(
        &self,
        user: Uuid,
        verified: bool,
    ) -> Result<SetVerified, HaloError> {
        self.set_verified_if(user, verified, None)
    }

    /// Compare a scan under the same lock as the write. A reset can replace
    /// the keys and clear the changed flag between two separate operations.
    pub(crate) fn set_verified_if(
        &self,
        user: Uuid,
        verified: bool,
        scanned: Option<&Fingerprint>,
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
        if let Some(expected) = scanned {
            let Ok(keys) =
                UserPublicKeys::from_slices(pin.x25519.as_bytes(), pin.ed25519.as_bytes())
            else {
                return Ok(SetVerified::Changed);
            };
            if &fingerprint(&keys) != expected {
                return Ok(SetVerified::Changed);
            }
        }
        if pin.verified != verified {
            pin.verified = verified;
            self.write(&file)?;
        }
        Ok(SetVerified::Done)
    }

    /// The username each pinned user is known by (those with one).
    pub(crate) fn usernames(&self) -> Result<HashMap<Uuid, String>, HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self
            .read()?
            .accounts
            .get(&self.account_id)
            .map(|pins| {
                pins.iter()
                    .filter_map(|(u, p)| Some((*u, p.username.clone()?)))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The keys pinned for `user`, if any.
    pub(crate) fn pinned_keys(&self, user: Uuid) -> Result<Option<PublicKeys>, HaloError> {
        self.get(user)?
            .map(|pin| {
                PinKeys {
                    x25519: pin.x25519,
                    ed25519: pin.ed25519,
                }
                .to_public()
            })
            .transpose()
    }

    /// Moves `user`'s pin to `keys` after a verified reset (a `recover` in a
    /// verified log, or a `key_reset` signed by the pinned recovery key):
    /// the old keys are kept in `reset_from`, `verified` and `changed` are
    /// cleared and `keys_reset_at` is `at`. Nothing for a user with no pin
    /// (they are pinned on first sight), or one already pinned to `keys`.
    pub(crate) fn move_pin(&self, user: Uuid, keys: &PublicKeys, at: i64) -> Result<(), HaloError> {
        let _guard = PINS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        let Some(pin) = file
            .accounts
            .get_mut(&self.account_id)
            .and_then(|pins| pins.get_mut(&user))
        else {
            return Ok(());
        };
        let pinned = PinKeys {
            x25519: pin.x25519.clone(),
            ed25519: pin.ed25519.clone(),
        };
        if pinned.matches(keys) {
            return Ok(());
        }
        let new = PinKeys::of(keys);
        pin.x25519 = new.x25519;
        pin.ed25519 = new.ed25519;
        pin.verified = false;
        pin.changed = None;
        pin.keys_reset_at = Some(at);
        pin.reset_from = Some(pinned);
        self.write(&file)
    }

    /// Whether `keys` are the ones `user`'s pin was moved from by a reset.
    fn moved_from(&self, user: Uuid, keys: &PublicKeys) -> Result<bool, HaloError> {
        Ok(self
            .get(user)?
            .and_then(|pin| pin.reset_from)
            .is_some_and(|from| from.matches(keys)))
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

/// A log and grant that passed every check.
pub(crate) struct Verified {
    pub state: LogState,
    /// What the grant opens: the VK, and by the member's scope in the log the
    /// CAK or the CKs, plus the Personal Key, derived on this device from the
    /// key pair (a server never supplies it).
    pub keys: VaultKeys,
    pub role: Role,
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

/// When a served `key_reset` statement moves `user`'s pin from `pinned` to
/// `new`: it decodes, is signed by `recovery`, and names `user`, `pinned` as
/// old and `new` as new. Returns its claimed time; `None` otherwise.
fn key_reset_moves(
    statement: &[u8],
    recovery: &PublicKeys,
    user: Uuid,
    pinned: &PublicKeys,
    new: &PublicKeys,
) -> Option<i64> {
    let reset = SignedKeyReset::from_bytes(statement).ok()?;
    let st = &reset.statement;
    if reset.verify(&recovery.ed25519).is_err()
        || st.user_id != user
        || st.old != *pinned
        || st.new != *new
    {
        return None;
    }
    Some(i64::try_from(st.time).unwrap_or(i64::MAX))
}

/// What a log says of its users' keys.
#[derive(Debug, Default)]
struct LogKeys {
    /// The newest keys each user has: from their latest `add` (or the
    /// genesis), or a `recover` after it.
    keys: BTreeMap<Uuid, PublicKeys>,
    /// Every user who signed. The recovery signer ([`RECOVERY_SIGNER`]) is
    /// no user: replay checks its signatures against the logged recovery
    /// key, and it has no pin.
    signers: BTreeSet<Uuid>,
    /// The users with a `recover` since their latest `add`: the keys each
    /// `recover` replaced (oldest first) and the time of the last one.
    resets: BTreeMap<Uuid, (Vec<PublicKeys>, i64)>,
}

fn keys_in_log(entries: &[LogEntry]) -> LogKeys {
    let mut out = LogKeys::default();
    for entry in entries {
        if entry.signer() != RECOVERY_SIGNER {
            out.signers.insert(entry.signer());
        }
        match entry.body() {
            EntryBody::Genesis {
                creator: user,
                keys: k,
                ..
            }
            | EntryBody::Add { user, keys: k, .. } => {
                out.keys.insert(*user, *k);
                out.resets.remove(user);
            }
            EntryBody::Recover { user, keys: k } => {
                let before = out.keys.insert(*user, *k);
                let (replaced, at) = out.resets.entry(*user).or_default();
                replaced.extend(before);
                *at = entry.unsigned().time;
            }
            _ => {}
        }
    }
    out
}

/// The pins a verified log moves: each user whose pin holds keys a
/// `recover` in the log replaced (since their latest `add`), with their
/// newest keys and when the last `recover` claims it happened.
fn pin_moves(
    pins: &PinStore,
    log: &LogKeys,
) -> Result<BTreeMap<Uuid, (PublicKeys, i64)>, HaloError> {
    let mut moves = BTreeMap::new();
    for (user, (replaced, at)) in &log.resets {
        let Some(pinned) = pins.pinned_keys(*user)? else {
            continue;
        };
        if replaced.contains(&pinned) && log.keys.get(user) != Some(&pinned) {
            moves.insert(*user, (log.keys[user], *at));
        }
    }
    Ok(moves)
}

/// Whose vault is being opened, and where their pins are.
#[derive(Clone, Copy)]
pub(crate) struct Who<'a> {
    pub vault: Uuid,
    pub user: Uuid,
    pub me: &'a UserKeyPair,
    pub pins: &'a PinStore,
}

/// Tells whether none of the credentials with these ids exists any more
/// (each was deleted, or never was): their keys may be missing from a grant.
pub(crate) type GoneCheck<'a> = &'a dyn Fn(&[Uuid]) -> Result<bool, HaloError>;

/// Every check of an open, offline: replay, checkpoint, pins, grant.
/// `names` are usernames to store with new pins. A grant missing the keys of
/// some Selected credentials is taken as it is (it was checked online when
/// it was cached); see [`verify_with`].
pub(crate) fn verify(
    who: &Who<'_>,
    entries: &[LogEntry],
    checkpoint: Option<Checkpoint>,
    grant: &Grant,
    names: &HashMap<Uuid, String>,
) -> Result<Verified, HaloError> {
    verify_with(
        who,
        entries,
        checkpoint,
        grant,
        names,
        &|_| Ok(true),
        || None,
    )
}

/// [`verify`], where a grant may lack the keys of Selected credentials only
/// when `gone` says none of them exists any more (a recovered member's grant
/// carries only live credentials' keys, spec 2026-11-11 §13 R2);
/// `KeysMismatch` otherwise.
pub(crate) fn verify_with(
    who: &Who<'_>,
    entries: &[LogEntry],
    checkpoint: Option<Checkpoint>,
    grant: &Grant,
    names: &HashMap<Uuid, String>,
    gone: GoneCheck<'_>,
    server_recovery: impl FnOnce() -> Option<(PublicKeys, Vec<SignedSuccessor>)>,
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

    let log_keys = keys_in_log(entries);
    let moves = pin_moves(pins, &log_keys)?;
    let checks = pins.peek(&log_keys.keys)?;
    // Keys that differ from a pin: not those a verified `recover` moves the
    // pin past, nor those the pin was moved from by a reset when the log
    // hasn't caught up with it yet. Those old keys vouch only for entries
    // this device had verified before (up to its checkpoint): a newer entry
    // signed with them is a key change.
    let verified_up_to = checkpoint.map(|cp| cp.seq);
    let signed_since = |u: Uuid| {
        entries
            .iter()
            .any(|e| e.signer() == u && verified_up_to.is_none_or(|seq| e.seq() > seq))
    };
    let mut changed = BTreeMap::new();
    for (u, c) in &checks {
        if *c == PinCheck::Changed
            && !moves.contains_key(u)
            && !(pins.moved_from(*u, &log_keys.keys[u])? && !signed_since(*u))
        {
            changed.insert(*u, log_keys.keys[u]);
        }
    }
    let blocking = changed
        .keys()
        .find(|u| log_keys.signers.contains(u))
        .copied();
    if let Some(changed_user) = blocking {
        // The warning is kept (those users already have a pin); nobody is
        // pinned from a log that isn't accepted.
        pins.observe_all(&changed, names)?;
        let name = pins
            .get(changed_user)?
            .and_then(|p| p.username)
            .or_else(|| names.get(&changed_user).cloned())
            .unwrap_or_else(|| format!("A member ({changed_user})"));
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
    let (keys, missing) = open_grant(vault, user, me, &state, member, grant)?;
    if !missing.is_empty() && !gone(&missing)? {
        return Err(HaloError::keys_mismatch());
    }
    // Everything checked out: only now do pins move along the log's
    // `recover`s, and are the log's members pinned (first sight) or
    // compared and flagged (a non-signer whose key changed). Keys a pin was
    // moved from are left alone.
    for (u, (keys, at)) in &moves {
        pins.move_pin(*u, keys, *at)?;
    }
    let mut seen = log_keys.keys;
    for (u, c) in &checks {
        if *c == PinCheck::Changed && !moves.contains_key(u) && !changed.contains_key(u) {
            seen.remove(u);
        }
    }
    pins.observe_all(&seen, names)?;
    // Only a verified vault can establish the first account-wide recovery
    // pin. Prefer the server's current key if it agrees with the log or
    // follows its key through signed successors. Offline, use the log.
    let mut recovery = state.recovery;
    if entries
        .iter()
        .any(|e| matches!(e.body(), EntryBody::RecoveryOn { .. }))
        && pins.recovery_pin()?.is_none()
    {
        if let Some((served, chain)) = server_recovery() {
            if recovery.is_none_or(|logged| {
                logged == served || follow_successors(&logged, &chain).ok() == Some(served)
            }) {
                recovery = Some(served);
            }
        }
    }
    if let Some(key) = recovery {
        pins.pin_recovery(&key)?;
    }
    Ok(Verified {
        role: member.role,
        keys,
        state,
    })
}

/// Opens `grant` and accepts each key only if it matches the log's
/// commitment. For a Selected scope, every sealed credential key must be one
/// of the scope's, at most once; the scope's ids without one are returned
/// (the caller decides whether those credentials are gone).
fn open_grant(
    vault: Uuid,
    user: Uuid,
    me: &UserKeyPair,
    state: &LogState,
    member: &halo_vault_log::Member,
    grant: &Grant,
) -> Result<(VaultKeys, Vec<Uuid>), HaloError> {
    let mut missing = Vec::new();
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
            // Only the chosen credentials' keys, each once and as committed.
            let mut sealed_ids = BTreeSet::new();
            for sealed in &grant.wrapped_cks {
                if !ids.contains(&sealed.credential_id) || !sealed_ids.insert(sealed.credential_id)
                {
                    return Err(HaloError::keys_mismatch());
                }
            }
            let mut cks = HashMap::new();
            for id in ids {
                let Some(sealed) = grant.wrapped_cks.iter().find(|s| s.credential_id == *id) else {
                    missing.push(*id);
                    continue;
                };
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
    Ok((keys.with_pk(me.personal_key(vault, user)), missing))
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
            KeyTrust::New | KeyTrust::Verified | KeyTrust::KeysReset { .. } => None,
        };
        Some((name, signer, trust))
    }

    pub(crate) fn pins(&self) -> Result<PinStore, HaloError> {
        Ok(PinStore::new(self.registry()?.root(), &self.account_id()))
    }

    /// [`PinStore::observe_all`] for people seen outside a vault (search
    /// results, holder lists, group grants), where the one way past a
    /// changed key is a reset an admin approved: for each user whose keys
    /// differ from their pin, when this device has a recovery pin, the
    /// server's `key_reset` statement (`GET /users/{id}/key-reset`) must be
    /// signed by that key, name the user, the pinned keys as old and the
    /// keys seen as new. Then the pin moves ([`PinStore::move_pin`]) and the
    /// check is [`PinCheck::Match`]. Anything else leaves it `Changed`.
    pub(crate) fn observe_people(
        &self,
        seen: &BTreeMap<Uuid, PublicKeys>,
        names: &HashMap<Uuid, String>,
    ) -> Result<BTreeMap<Uuid, PinCheck>, HaloError> {
        let pins = self.pins()?;
        let mut checks = pins.observe_all(seen, names)?;
        let changed: Vec<Uuid> = checks
            .iter()
            .filter(|(_, c)| **c == PinCheck::Changed)
            .map(|(u, _)| *u)
            .collect();
        if changed.is_empty() {
            return Ok(checks);
        }
        let Some(recovery) = pins.recovery_pin()? else {
            return Ok(checks);
        };
        for user in changed {
            if self.follow_key_reset(&pins, &recovery, user, &seen[&user])? {
                checks.insert(user, PinCheck::Match);
            }
        }
        Ok(checks)
    }

    /// Moves `user`'s pin to `new` when the server's `key_reset` statement
    /// for them checks out against `recovery` (see
    /// [`Self::observe_people`]); false, with nothing changed, otherwise.
    /// The fetch is best effort: a server that can't serve one moves nothing.
    fn follow_key_reset(
        &self,
        pins: &PinStore,
        recovery: &PublicKeys,
        user: Uuid,
        new: &PublicKeys,
    ) -> Result<bool, HaloError> {
        let Some(pinned) = pins.pinned_keys(user)? else {
            return Ok(false);
        };
        let Ok(Ok(served)) =
            self.call_raw(|api, access| async move { api.key_reset_of(&access, user).await })
        else {
            return Ok(false);
        };
        let Some(at) = key_reset_moves(served.statement.as_bytes(), recovery, user, &pinned, new)
        else {
            return Ok(false);
        };
        pins.move_pin(user, new, at)?;
        Ok(true)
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

    /// Whether none of the credentials `ids` has a live record on the server
    /// (each deleted, or never there): reads the vault's records from the
    /// start. Only a grant that lacks some credential keys asks.
    fn credentials_gone(&self, vault: Uuid, ids: &[Uuid]) -> Result<bool, HaloError> {
        let mut cursor = 0;
        loop {
            let page =
                self.call(
                    |api, access| async move { api.changes(&access, vault, cursor, 500).await },
                )?;
            let live = page
                .records
                .iter()
                .any(|r| !r.deleted && Uuid::parse_str(&r.id).is_ok_and(|id| ids.contains(&id)));
            if live {
                return Ok(false);
            }
            // ApiClient rejects non-advancing continuations. Only a completed
            // scan establishes that every missing credential is gone.
            if !page.more {
                return Ok(true);
            }
            cursor = page.next_cursor;
        }
    }

    /// Usernames for users the pins don't name yet (best effort).
    fn member_names(
        &self,
        vault: Uuid,
        entries: &[LogEntry],
        pins: &PinStore,
    ) -> HashMap<Uuid, String> {
        let users: BTreeSet<Uuid> = keys_in_log(entries).keys.keys().copied().collect();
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
            let names = self.member_names(vault, &entries, &pins);
            let who = Who {
                vault,
                user,
                me,
                pins: &pins,
            };
            let gone = |ids: &[Uuid]| self.credentials_gone(vault, ids);
            match verify_with(
                &who,
                &entries,
                stored.checkpoint,
                &summary.grant,
                &names,
                &gone,
                || {
                    crate::server_recovery::fetch_server_key(self)
                        .ok()
                        .flatten()
                },
            ) {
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
    fn a_scan_cannot_verify_a_replacement_pin_after_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let user = Uuid::new_v4();
        let original = UserKeyPair::generate();
        let replacement = UserKeyPair::generate();
        pins.observe_all(
            &BTreeMap::from([(user, public(&original))]),
            &HashMap::new(),
        )
        .unwrap();
        let scanned = fingerprint(&original.public());
        pins.move_pin(user, &public(&replacement), 123).unwrap();
        assert_eq!(
            pins.set_verified_if(user, true, Some(&scanned)).unwrap(),
            SetVerified::Changed
        );
        assert!(!pins.get(user).unwrap().unwrap().verified);
        let current = fingerprint(&replacement.public());
        assert_eq!(
            pins.set_verified_if(user, true, Some(&current)).unwrap(),
            SetVerified::Done
        );
        assert!(pins.get(user).unwrap().unwrap().verified);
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
        assert_eq!(ok.role, Role::Manager);
        assert_eq!(ok.state.member(user).unwrap().scope, Scope::All);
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

    fn public(k: &UserKeyPair) -> PublicKeys {
        let p = k.public();
        PublicKeys {
            x25519: p.x25519,
            ed25519: p.ed25519,
        }
    }

    /// ada's vault: bob added as a Manager with `bob_old`, then whatever
    /// `more` appends (each signed by the key pair given with it).
    fn with_bob(
        ada: &UserKeyPair,
        ada_id: Uuid,
        bob: Uuid,
        bob_old: &UserKeyPair,
        more: &[(&UserKeyPair, Uuid, EntryBody)],
    ) -> (Uuid, NewServerVault, Vec<LogEntry>) {
        let vault = Uuid::new_v4();
        let new = new_server_vault(
            ada,
            ada_id,
            vault,
            &VaultKey::generate(),
            &VaultKey::generate(),
        )
        .unwrap();
        let mut log = new.cache.log.clone();
        let mut push = |signer: &UserKeyPair, id: Uuid, body: EntryBody| {
            let state = replay(vault, &log).unwrap();
            let unsigned = state.next_entry(id, 500 + log.len() as i64, body);
            let message = unsigned.signing_message().unwrap();
            log.push(unsigned.into_signed(signer.sign(&message)).unwrap());
        };
        push(
            ada,
            ada_id,
            EntryBody::Add {
                user: bob,
                keys: public(bob_old),
                role: Role::Manager,
                scope: Scope::All,
                ck_commits: Vec::new(),
                via_rules: Vec::new(),
            },
        );
        for (signer, id, body) in more {
            push(signer, *id, body.clone());
        }
        (vault, new, log)
    }

    #[test]
    fn recovery_pin_requires_the_requested_vault_checkpoint_member_and_grant() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let me = UserKeyPair::generate();
        let user = Uuid::new_v4();
        let recovery = public(&UserKeyPair::generate());
        let (vault, new, log) = with_bob(
            &me,
            user,
            Uuid::new_v4(),
            &UserKeyPair::generate(),
            &[(&me, user, EntryBody::RecoveryOn { keys: recovery })],
        );
        let who = Who {
            vault,
            user,
            me: &me,
            pins: &pins,
        };
        let grant = &new.cache.grant;
        let mut stale = grant.clone();
        stale.key_id += 1;
        let mut fork = head_of(&log).unwrap();
        fork.hash[0] ^= 1;
        let reject = |subject: &Who<'_>, checkpoint, supplied: &Grant| {
            assert!(verify_with(
                subject,
                &log,
                checkpoint,
                supplied,
                &HashMap::new(),
                &|_| Ok(true),
                || panic!("must not consult the server key for a rejected vault")
            )
            .is_err());
            assert_eq!(pins.recovery_pin().unwrap(), None);
        };
        reject(
            &Who {
                vault: Uuid::new_v4(),
                ..who
            },
            None,
            grant,
        );
        reject(&who, Some(fork), grant);
        reject(
            &Who {
                user: Uuid::new_v4(),
                ..who
            },
            None,
            grant,
        );
        reject(&who, None, &stale);
        verify_with(
            &who,
            &log,
            None,
            grant,
            &HashMap::new(),
            &|_| Ok(true),
            || Some((recovery, Vec::new())),
        )
        .unwrap();
        assert_eq!(pins.recovery_pin().unwrap(), Some(recovery));
    }

    fn add_cy() -> EntryBody {
        EntryBody::Add {
            user: Uuid::new_v4(),
            keys: keys(40),
            role: Role::Viewer,
            scope: Scope::All,
            ck_commits: Vec::new(),
            via_rules: Vec::new(),
        }
    }

    /// A verified `recover` moves the pin, so a recovered Manager who signs
    /// later entries doesn't close the vault.
    #[test]
    fn a_verified_recover_moves_the_pin_of_the_member_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let (ada, bob_old, bob_new) = (
            UserKeyPair::generate(),
            UserKeyPair::generate(),
            UserKeyPair::generate(),
        );
        let (ada_id, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let recover = EntryBody::Recover {
            user: bob,
            keys: public(&bob_new),
        };
        let (vault, new, log) = with_bob(
            &ada,
            ada_id,
            bob,
            &bob_old,
            &[(&ada, ada_id, recover), (&bob_new, bob, add_cy())],
        );
        pins.observe_all(
            &BTreeMap::from([(bob, public(&bob_old))]),
            &HashMap::from([(bob, "bob".to_owned())]),
        )
        .unwrap();
        pins.set_verified(bob, true).unwrap();
        let who = Who {
            vault,
            user: ada_id,
            me: &ada,
            pins: &pins,
        };
        verify(&who, &log, None, &new.cache.grant, &HashMap::new()).unwrap();
        let pin = pins.get(bob).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), public(&bob_new).x25519);
        assert!(!pin.verified && pin.changed.is_none());
        assert_eq!(pin.keys_reset_at, Some(502));
        assert_eq!(pin.reset_from, Some(PinKeys::of(&public(&bob_old))));
        assert_eq!(
            crate::server_members::trust_of(Some(&pin)),
            KeyTrust::KeysReset { at: 502 }
        );
        // Again: nothing moves twice.
        verify(&who, &log, None, &new.cache.grant, &HashMap::new()).unwrap();
        assert_eq!(pins.get(bob).unwrap().unwrap(), pin);
    }

    /// A `recover` doesn't wash out a pin of keys the log never gave the user.
    #[test]
    fn a_recover_does_not_move_a_pin_of_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let (ada, bob_old, bob_new) = (
            UserKeyPair::generate(),
            UserKeyPair::generate(),
            UserKeyPair::generate(),
        );
        let (ada_id, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let recover = EntryBody::Recover {
            user: bob,
            keys: public(&bob_new),
        };
        let (vault, new, log) = with_bob(
            &ada,
            ada_id,
            bob,
            &bob_old,
            &[(&ada, ada_id, recover), (&bob_new, bob, add_cy())],
        );
        pins.observe_all(&BTreeMap::from([(bob, keys(5))]), &HashMap::new())
            .unwrap();
        let who = Who {
            vault,
            user: ada_id,
            me: &ada,
            pins: &pins,
        };
        let err = verify(&who, &log, None, &new.cache.grant, &HashMap::new())
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::KeyChanged);
        let pin = pins.get(bob).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), &[5; 32]);
        assert_eq!(pin.keys_reset_at, None);
    }

    /// A pin moved by a signed reset outside the vault accepts the keys it
    /// moved from in a log that hasn't re-granted the user yet, for the
    /// entries this device had verified (up to its checkpoint) only.
    #[test]
    fn a_log_behind_a_reset_is_not_a_key_change_up_to_the_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let (ada, bob_old, bob_new) = (
            UserKeyPair::generate(),
            UserKeyPair::generate(),
            UserKeyPair::generate(),
        );
        let (ada_id, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let (vault, new, log) = with_bob(
            &ada,
            ada_id,
            bob,
            &bob_old,
            &[(&bob_old, bob, add_cy()), (&bob_old, bob, add_cy())],
        );
        let who = Who {
            vault,
            user: ada_id,
            me: &ada,
            pins: &pins,
        };
        // This device verified the log up to bob's first entry...
        let seen = &log[..3];
        verify(&who, seen, None, &new.cache.grant, &HashMap::new()).unwrap();
        let checkpoint = head_of(seen);
        // ...then a signed reset moved its pin for bob.
        pins.move_pin(bob, &public(&bob_new), 77).unwrap();
        verify(&who, seen, checkpoint, &new.cache.grant, &HashMap::new()).unwrap();
        let pin = pins.get(bob).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), public(&bob_new).x25519);
        assert_eq!(pin.changed, None);
        assert_eq!(pin.keys_reset_at, Some(77));
        // A newer entry signed with the replaced keys is a key change.
        assert_eq!(
            verify(&who, &log, checkpoint, &new.cache.grant, &HashMap::new())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::KeyChanged
        );
        // So is the whole log on a device that never verified it before.
        let fresh_dir = tempfile::tempdir().unwrap();
        let fresh_pins = PinStore::new(fresh_dir.path(), "acct");
        fresh_pins
            .observe_all(&BTreeMap::from([(bob, public(&bob_old))]), &HashMap::new())
            .unwrap();
        fresh_pins.move_pin(bob, &public(&bob_new), 77).unwrap();
        let fresh_who = Who {
            pins: &fresh_pins,
            ..who
        };
        assert_eq!(
            verify(&fresh_who, seen, None, &new.cache.grant, &HashMap::new())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::KeyChanged
        );
        // Keys from before that are a change too.
        pins.move_pin(bob, &keys(9), 78).unwrap();
        assert_eq!(
            verify(&who, seen, checkpoint, &new.cache.grant, &HashMap::new())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::KeyChanged
        );
    }

    /// Each way a served `key_reset` can fail to move a pin.
    #[test]
    fn a_key_reset_moves_a_pin_only_when_every_part_checks_out() {
        use halo_core_vault::RecoverySeed;
        use halo_vault_log::KeyResetStatement;
        let seed = RecoverySeed::generate();
        let recovery = {
            let p = seed.key_pair().public();
            PublicKeys {
                x25519: p.x25519,
                ed25519: p.ed25519,
            }
        };
        let user = Uuid::new_v4();
        let (old, new) = (keys(1), keys(3));
        let statement = |signer: &UserKeyPair, user: Uuid, old: PublicKeys, new: PublicKeys| {
            let st = KeyResetStatement {
                request_id: Uuid::new_v4(),
                user_id: user,
                old,
                new,
                time: 1_700_000_000,
            };
            let signature = signer.sign(&st.signing_message());
            st.into_signed(signature).to_bytes()
        };
        let good = statement(&seed.key_pair(), user, old, new);
        assert_eq!(
            key_reset_moves(&good, &recovery, user, &old, &new),
            Some(1_700_000_000)
        );
        let other = RecoverySeed::generate().key_pair();
        let refused = [
            statement(&other, user, old, new),
            statement(&seed.key_pair(), Uuid::new_v4(), old, new),
            statement(&seed.key_pair(), user, keys(5), new),
            statement(&seed.key_pair(), user, old, keys(7)),
            b"not a statement".to_vec(),
        ];
        for bytes in refused {
            assert_eq!(key_reset_moves(&bytes, &recovery, user, &old, &new), None);
        }
    }

    /// A grant may lack Selected credential keys only for credentials that
    /// are gone; a key outside the scope, or twice, is refused.
    #[test]
    fn a_selected_grant_may_miss_only_gone_credentials() {
        use halo_core_vault::{commit_credential_key, seal_credential_key};
        use halo_server_api::SealedCk;
        let dir = tempfile::tempdir().unwrap();
        let pins = PinStore::new(dir.path(), "acct");
        let (ada, bob_keys) = (UserKeyPair::generate(), UserKeyPair::generate());
        let (ada_id, bob) = (Uuid::new_v4(), Uuid::new_v4());
        let (vault, vk, cak) = (Uuid::new_v4(), VaultKey::generate(), VaultKey::generate());
        let new = new_server_vault(&ada, ada_id, vault, &vk, &cak).unwrap();
        let (c1, c2, c3) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let (k1, k2) = (VaultKey::generate(), VaultKey::generate());
        let mut log = new.cache.log.clone();
        let state = replay(vault, &log).unwrap();
        let unsigned = state.next_entry(
            ada_id,
            1,
            EntryBody::Add {
                user: bob,
                keys: public(&bob_keys),
                role: Role::Viewer,
                scope: Scope::Selected(vec![c1, c2]),
                ck_commits: vec![
                    halo_vault_log::CkCommitment {
                        credential_id: c1,
                        commitment: commit_credential_key(&k1, vault, c1),
                    },
                    halo_vault_log::CkCommitment {
                        credential_id: c2,
                        commitment: commit_credential_key(&k2, vault, c2),
                    },
                ],
                via_rules: Vec::new(),
            },
        );
        let message = unsigned.signing_message().unwrap();
        log.push(unsigned.into_signed(ada.sign(&message)).unwrap());
        let sealed = |id: Uuid, key: &VaultKey| SealedCk {
            credential_id: id,
            sealed: Blob(seal_credential_key(&bob_keys.public(), vault, bob, id, key).unwrap()),
        };
        let grant = |cks: Vec<SealedCk>| Grant {
            role: WireRole::Viewer,
            scope: WireScope::All,
            key_id: FIRST_KEY_ID,
            cak_key_id: NEW_CAK_KEY_ID,
            wrapped_vk: Blob(seal_vault_key(&bob_keys.public(), vault, bob, &vk).unwrap()),
            wrapped_cak: None,
            wrapped_cks: cks,
        };
        let who = Who {
            vault,
            user: bob,
            me: &bob_keys,
            pins: &pins,
        };
        let names = HashMap::new();
        let gone_c2 = |ids: &[Uuid]| Ok(ids == [c2]);
        let run = |g: &Grant| verify_with(&who, &log, None, g, &names, &gone_c2, || None);
        // Whole, or missing only the gone one.
        assert!(run(&grant(vec![sealed(c1, &k1), sealed(c2, &k2)])).is_ok());
        let partial = run(&grant(vec![sealed(c1, &k1)])).unwrap();
        assert!(partial.keys.cks.contains_key(&c1) && !partial.keys.cks.contains_key(&c2));
        // Missing a live one.
        let kind = |r: Result<Verified, HaloError>| r.err().unwrap().kind();
        assert_eq!(
            kind(run(&grant(vec![sealed(c2, &k2)]))),
            ErrorKind::KeysMismatch
        );
        // A key outside the scope, or one twice.
        assert_eq!(
            kind(run(&grant(vec![sealed(c1, &k1), sealed(c3, &k2)]))),
            ErrorKind::KeysMismatch
        );
        assert_eq!(
            kind(run(&grant(vec![sealed(c1, &k1), sealed(c1, &k1)]))),
            ErrorKind::KeysMismatch
        );
        // A key that misses its commitment.
        assert_eq!(
            kind(run(&grant(vec![sealed(c1, &k2)]))),
            ErrorKind::KeysMismatch
        );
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

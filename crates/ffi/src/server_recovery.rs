//! The server's recovery key, from a Recovery admin's app (spec 2026-11-11
//! §3, §8.1): setting it up, break-glass sessions, waiting holders and
//! sharing the seed, replacing the key, and the recovery-key pin.
//!
//! # Seeds stay in memory
//!
//! A holder's seed is fetched (`GET /recovery/seed`) and opened each time it
//! is needed; it is never stored. A break-glass session's seed and a pending
//! set-up or replacement live in the account's [`RecoveryMemory`], which
//! `lock_key_pair` and sign-out clear. Before a seed is used, its public keys
//! must be the server's current recovery key, and that key must be the one
//! this device trusts ([`ErrorKind::RecoveryKeyChanged`] otherwise).
//!
//! # The recovery-key pin
//!
//! Every `GET /recovery/key` goes through [`server_key`]: the key is pinned
//! per account on first sight, and a different key moves the pin only when
//! the server's successor statements lead from the pin to it
//! ([`follow_successors`]). Any other key leaves the pin alone and is
//! reported as untrusted.
//!
//! # Break-glass
//!
//! The code's key pair signs `"halo recovery proof v1" ‖ nonce ‖ device id`
//! for a `POST /recovery/challenge` nonce. The server binds the proof to the
//! access token that answered, so when a holder call is refused after the
//! session's token was renewed, the proof is made again with the seed in
//! memory and the call retried once.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use halo_core_vault::{
    fingerprint, open_recovery_seed, seal_recovery_seed, RecoverySeed, UserKeyPair, UserPublicKeys,
    VaultError,
};
use halo_server_api::{
    Blob, ChallengeAnswer, ErrorCode, Holder, HolderState, PostSuccessor, PutRecoveryKey,
    SealedSeed, ShareSeed,
};
use halo_sync_http::{ApiClient, ClientError};
use halo_vault_log::{follow_successors, PublicKeys, SignedSuccessor, SuccessorStatement};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::{ErrorKind, HaloError};
use crate::server_account::{from_client, RecoverySession, ServerAccount};
use crate::server_members::trust_of;
use crate::server_trust::{now_secs, PinCheck, PinStore};
use crate::KeyTrust;

/// Domain separation prefix of a break-glass proof: the recovery Ed25519 key
/// signs `PROOF_CONTEXT ‖ nonce ‖ device id`.
pub(crate) const PROOF_CONTEXT: &[u8] = b"halo recovery proof v1";

// --- what Swift sees -------------------------------------------------------------

/// What this account can do with the server's recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecoveryRole {
    /// Not a Recovery admin (or the server has no recovery key).
    None,
    /// A Recovery admin waiting for a holder to share the recovery key.
    Waiting,
    /// A Recovery admin holding the recovery key.
    Holder,
    /// Acting as a holder with the break-glass code until Halo locks.
    BreakGlass,
}

/// The server's recovery key as this account sees it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecoveryStatus {
    /// The server has a recovery key.
    pub set_up: bool,
    /// The server's current recovery key: six groups of five digits.
    pub fingerprint: Option<String>,
    /// What the fingerprint's QR code holds (`halo-recovery-fp:<hex>`).
    pub qr: Option<String>,
    /// The server's key is not the one this device pinned and no signed
    /// successor leads to it: nothing that uses the key goes ahead.
    pub key_changed: bool,
    /// What this account can do with the key.
    pub role: RecoveryRole,
    /// Recovery admins waiting for the key (holders and break-glass only).
    pub waiting_holders: u32,
    /// Open recovery requests (holders and break-glass only).
    pub open_requests: u32,
}

/// A Recovery admin waiting for the recovery key.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HolderInfo {
    /// The server's user id; pass it to `share_recovery_key`.
    pub user_id: String,
    /// Their username.
    pub username: String,
    /// Their keys' fingerprint: six groups of five digits.
    pub fingerprint: String,
    /// How their keys compare with this device's pin.
    pub trust: KeyTrust,
}

// --- seeds in memory -------------------------------------------------------------

/// A break-glass code shown, waiting to be typed back.
struct Pending {
    seed: RecoverySeed,
    /// The key it replaces; `None` for the server's first key.
    replaces: Option<PublicKeys>,
}

/// The recovery seeds an account holds in memory. Lives in the account's
/// state; cleared when the key pair locks and on sign-out.
#[derive(Default)]
pub(crate) struct RecoveryMemory {
    /// The break-glass session's seed.
    break_glass: Option<RecoverySeed>,
    /// A set-up or replacement waiting for its code to be typed back.
    pending: Option<Pending>,
    /// The key pair of the user's own open recovery request, adopted once a
    /// Recovery admin approves it ([`crate::server_recovery_requests`]).
    requested: Option<UserKeyPair>,
    /// Last request started here, retained through adoption and cancellation
    /// so an older in-flight status call cannot affect its replacement.
    pub(crate) request_id: Option<Uuid>,
    /// The requested key pair once adopted, until Swift is handed its
    /// private bytes for the Keychain (once).
    adopted: Option<UserKeyPair>,
    /// The open requests this device listed, by id: the new keys (and the
    /// old ones) shown with them. An approval signs only these.
    shown: HashMap<Uuid, ShownRequest>,
}

/// The keys of a recovery request as this device showed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShownRequest {
    pub(crate) user_id: Uuid,
    pub(crate) new: PublicKeys,
    pub(crate) old: Option<PublicKeys>,
}

impl RecoveryMemory {
    /// Forgets every seed (each is zeroized on drop).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether a break-glass session is under way.
    pub(crate) fn in_break_glass(&self) -> bool {
        self.break_glass.is_some()
    }

    /// Keeps the key pair of a recovery request just made.
    pub(crate) fn set_requested(&mut self, id: Uuid, keys: UserKeyPair) {
        self.request_id = Some(id);
        self.adopted = None;
        self.requested = Some(keys);
    }

    pub(crate) fn has_requested_keys(&self) -> bool {
        self.requested.is_some()
    }

    /// The public keys of the requested key pair, if one waits for approval.
    pub(crate) fn requested_public(&self) -> Option<UserPublicKeys> {
        self.requested.as_ref().map(UserKeyPair::public)
    }

    /// Retain one copy for the Keychain handoff and return the active keys.
    pub(crate) fn adopt_requested(&mut self) -> Result<Option<UserKeyPair>, HaloError> {
        let Some(keys) = &self.requested else {
            return Ok(None);
        };
        self.adopted = Some(
            UserKeyPair::from_private_bytes(&keys.private_bytes())
                .map_err(HaloError::from_vault)?,
        );
        Ok(self.requested.take())
    }

    /// The adopted key pair not yet handed to Swift; handed out once.
    pub(crate) fn take_adopted(&mut self) -> Option<UserKeyPair> {
        self.adopted.take()
    }

    /// Remembers the requests just listed (replacing the earlier list).
    pub(crate) fn set_shown(&mut self, shown: HashMap<Uuid, ShownRequest>) {
        self.shown = shown;
    }

    /// The keys shown for request `id`, if this device listed it.
    pub(crate) fn shown(&self, id: Uuid) -> Option<ShownRequest> {
        self.shown.get(&id).copied()
    }

    pub(crate) fn forget_requested(&mut self) {
        self.requested = None;
    }
}

impl fmt::Debug for RecoveryMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryMemory(***)")
    }
}

/// Another copy of `seed` (it isn't `Clone`, so copies are deliberate).
pub(crate) fn copy_seed(seed: &RecoverySeed) -> RecoverySeed {
    // Infallible: `as_bytes` is exactly `RECOVERY_SEED_LEN` bytes, and the
    // length is all `from_bytes` checks.
    RecoverySeed::from_bytes(seed.as_bytes()).expect("a seed's own bytes are a seed")
}

impl ServerAccount {
    /// Whether a break-glass session's seed is held (tests).
    #[cfg(test)]
    pub(crate) fn has_break_glass_for_tests(&self) -> bool {
        self.with_recovery(|m| m.break_glass.is_some())
    }

    /// Whether a new recovery key waits for its code to be typed back.
    #[cfg(test)]
    pub(crate) fn has_pending_seed_for_tests(&self) -> bool {
        self.with_recovery(|m| m.pending.is_some())
    }
}

// --- keys and errors -------------------------------------------------------------

pub(crate) fn to_user(keys: &PublicKeys) -> UserPublicKeys {
    UserPublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    }
}

pub(crate) fn keys_of(seed: &RecoverySeed) -> PublicKeys {
    let public = seed.key_pair().public();
    PublicKeys {
        x25519: public.x25519,
        ed25519: public.ed25519,
    }
}

pub(crate) fn wire_keys(x25519: &Blob, ed25519: &Blob) -> Option<PublicKeys> {
    let keys = UserPublicKeys::from_slices(x25519.as_bytes(), ed25519.as_bytes()).ok()?;
    Some(PublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
}

pub(crate) fn fingerprint_of(keys: &PublicKeys) -> String {
    fingerprint(&to_user(keys)).display()
}

pub(crate) fn not_set_up() -> HaloError {
    HaloError::new(
        ErrorKind::RecoveryNotSetUp,
        "This server has no recovery key yet. A Recovery admin sets it up first.",
        false,
    )
}

pub(crate) fn key_changed(server: &PublicKeys) -> HaloError {
    HaloError::new(
        ErrorKind::RecoveryKeyChanged,
        format!(
            "The server's recovery key changed and Halo can't confirm the new one. \
             Check its fingerprint, {}, with a Recovery admin.",
            fingerprint_of(server)
        ),
        false,
    )
}

fn seed_for_another_key() -> HaloError {
    HaloError::new(
        ErrorKind::RecoveryKeyChanged,
        "The recovery key Halo was given isn't the server's current one.",
        false,
    )
}

fn not_the_code() -> HaloError {
    HaloError::invalid("That isn't the break-glass code shown. Check each group and type it again.")
}

fn break_glass_format(e: VaultError) -> HaloError {
    match e {
        VaultError::RecoveryKeyTypo => HaloError::new(
            ErrorKind::RecoveryKeyTypo,
            "That break-glass code has a typo. Check each group and try again.",
            false,
        ),
        _ => HaloError::new(
            ErrorKind::RecoveryKeyFormat,
            "That doesn't look like a break-glass code.",
            false,
        ),
    }
}

pub(crate) fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

// --- the server's key and the pin --------------------------------------------------

/// The server's current recovery key, checked against this device's pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServerRecoveryKey {
    /// The current key.
    pub keys: PublicKeys,
    /// It is the pinned key, or signed successors lead to it from the pin
    /// (the pin has moved), or it was pinned now on first sight.
    pub trusted: bool,
}

/// `GET /recovery/key` with the pin check; `None` while the server has no key.
pub(crate) fn server_key(account: &ServerAccount) -> Result<Option<ServerRecoveryKey>, HaloError> {
    let Some((keys, chain)) = fetch_server_key(account)? else {
        return Ok(None);
    };
    let trusted = check_pin(&account.pins()?, &keys, &chain)?;
    Ok(Some(ServerRecoveryKey { keys, trusted }))
}

/// `GET /recovery/key` as served, with its successor statements (empty when
/// one of them doesn't decode: then only the pin itself counts). Pins
/// nothing: the caller decides whether the key may be pinned on first sight.
pub(crate) fn fetch_server_key(
    account: &ServerAccount,
) -> Result<Option<(PublicKeys, Vec<SignedSuccessor>)>, HaloError> {
    let info =
        match account.call_raw(|api, access| async move { api.recovery_key(&access).await })? {
            Ok(info) => info,
            Err(e) if e.code() == Some(ErrorCode::RecoveryNotSetUp) => return Ok(None),
            Err(e) => return Err(from_client(e, &account.host())),
        };
    let keys = wire_keys(&info.public_x25519, &info.public_ed25519).ok_or_else(|| {
        HaloError::unexpected("The server sent a recovery key Halo doesn't understand.")
    })?;
    // One malformed statement breaks the chain: only the pin itself counts.
    let chain: Vec<SignedSuccessor> = info
        .successors
        .iter()
        .map(|b| SignedSuccessor::from_bytes(b.as_bytes()))
        .collect::<Result<_, _>>()
        .unwrap_or_default();
    Ok(Some((keys, chain)))
}

/// Whether `to` is `from`, or signed successors in `chain` lead from `from`
/// to `to` (possibly before the chain's end).
pub(crate) fn reaches(from: &PublicKeys, chain: &[SignedSuccessor], to: &PublicKeys) -> bool {
    from == to || (0..chain.len()).any(|i| follow_successors(from, &chain[..=i]).ok() == Some(*to))
}

/// Pins `keys` on first sight, or moves the pin to them when `chain` leads
/// there from it. False (the pin unchanged) otherwise.
pub(crate) fn check_pin(
    pins: &PinStore,
    keys: &PublicKeys,
    chain: &[SignedSuccessor],
) -> Result<bool, HaloError> {
    match pins.pin_recovery(keys)? {
        PinCheck::New | PinCheck::Match => Ok(true),
        PinCheck::Changed => {
            let Some(pinned) = pins.recovery_pin()? else {
                return Ok(false);
            };
            if matches!(follow_successors(&pinned, chain), Ok(end) if end == *keys) {
                pins.move_recovery_pin(keys)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
    }
}

// --- holder calls ----------------------------------------------------------------

/// A holder endpoint call. Refused with `not_recovery_admin` while this
/// account is in a break-glass session, the proof is made again (for a
/// renewed access token) and the call retried once, but only when the
/// session's seed is still the server's current, trusted key; a stale seed
/// is forgotten instead.
pub(crate) fn holder_call_raw<T, F, Fut>(
    account: &ServerAccount,
    f: F,
) -> Result<Result<T, ClientError>, HaloError>
where
    F: Fn(ApiClient, Zeroizing<String>) -> Fut,
    Fut: std::future::Future<Output = Result<T, ClientError>>,
{
    match account.call_raw(&f)? {
        Err(e) if e.code() == Some(ErrorCode::NotRecoveryAdmin) => {
            let Some(seed) = account.with_recovery(|m| m.break_glass.as_ref().map(copy_seed))
            else {
                return Ok(Err(e));
            };
            let current = matches!(
                server_key(account),
                Ok(Some(server)) if server.trusted && server.keys == keys_of(&seed)
            );
            if !current {
                forget_break_glass(account, &seed);
                return Ok(Err(e));
            }
            if prove(account, &seed).is_err() {
                return Ok(Err(e));
            }
            account.call_raw(&f)
        }
        other => Ok(other),
    }
}

pub(crate) fn holder_call<T, F, Fut>(account: &ServerAccount, f: F) -> Result<T, HaloError>
where
    F: Fn(ApiClient, Zeroizing<String>) -> Fut,
    Fut: std::future::Future<Output = Result<T, ClientError>>,
{
    holder_call_raw(account, f)?.map_err(|e| from_client(e, &account.host()))
}

/// Answers a break-glass challenge with `seed`'s key pair, binding the proof
/// to the current access token.
fn prove(account: &ServerAccount, seed: &RecoverySeed) -> Result<(), HaloError> {
    let challenge =
        account.call(|api, access| async move { api.recovery_challenge(&access).await })?;
    let mut message = Vec::with_capacity(PROOF_CONTEXT.len() + challenge.nonce.len() + 16);
    message.extend_from_slice(PROOF_CONTEXT);
    message.extend_from_slice(challenge.nonce.as_bytes());
    message.extend_from_slice(account.device_id().as_bytes());
    let answer = ChallengeAnswer {
        nonce: challenge.nonce,
        signature: Blob(seed.key_pair().sign(&message).to_vec()),
    };
    account.call(|api, access| {
        let answer = answer.clone();
        async move { api.answer_recovery_challenge(&access, &answer).await }
    })
}

fn holders(account: &ServerAccount) -> Result<Vec<Holder>, HaloError> {
    holder_call(account, |api, access| async move {
        api.recovery_holders(&access).await
    })
}

// --- the seed in use -------------------------------------------------------------

/// A seed this account may use now: its keys are the server's current,
/// trusted recovery key.
pub(crate) struct Usable {
    pub(crate) seed: RecoverySeed,
    pub(crate) keys: PublicKeys,
    pub(crate) break_glass: bool,
}

/// Forgets the break-glass session if it is still `seed`'s.
fn forget_break_glass(account: &ServerAccount, seed: &RecoverySeed) {
    account.with_recovery(|m| {
        if m.break_glass
            .as_ref()
            .is_some_and(|s| s.as_bytes() == seed.as_bytes())
        {
            m.break_glass = None;
        }
    });
}

/// The break-glass session's seed, or the holder's own (fetched and opened
/// with the unlocked key pair), checked against the server's trusted key.
/// A break-glass seed for an earlier key ends the session and the holder's
/// own seed is tried.
pub(crate) fn usable_seed(account: &ServerAccount) -> Result<Usable, HaloError> {
    let server = server_key(account)?.ok_or_else(not_set_up)?;
    if !server.trusted {
        return Err(key_changed(&server.keys));
    }
    let held = account.with_recovery(|m| m.break_glass.as_ref().map(copy_seed));
    let held = match held {
        Some(seed) if keys_of(&seed) != server.keys => {
            forget_break_glass(account, &seed);
            None
        }
        other => other,
    };
    let (seed, break_glass) = match held {
        Some(seed) => (seed, true),
        None => (own_seed(account)?, false),
    };
    if keys_of(&seed) != server.keys {
        return Err(seed_for_another_key());
    }
    Ok(Usable {
        seed,
        keys: server.keys,
        break_glass,
    })
}

/// `GET /recovery/seed`, opened with this account's key pair.
fn own_seed(account: &ServerAccount) -> Result<RecoverySeed, HaloError> {
    let mine = account
        .call(|api, access| async move { api.my_recovery_seed(&access).await })
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                HaloError::new(
                    ErrorKind::NotRecoveryAdmin,
                    "No Recovery admin has shared the recovery key with you yet.",
                    false,
                )
            } else {
                e
            }
        })?;
    let me = account.keys_copy()?;
    open_recovery_seed(&me, account.user_id(), mine.sealed_seed.as_bytes())
        .map_err(|_| seed_for_another_key())
}

// --- the flows -------------------------------------------------------------------

/// [`ServerAccount::recovery_status`].
pub(crate) fn status(account: &ServerAccount) -> Result<RecoveryStatus, HaloError> {
    let Some(server) = server_key(account)? else {
        return Ok(RecoveryStatus {
            set_up: false,
            fingerprint: None,
            qr: None,
            key_changed: false,
            role: RecoveryRole::None,
            waiting_holders: 0,
            open_requests: 0,
        });
    };
    let fp = fingerprint(&to_user(&server.keys));
    let role = role(account, &server.keys)?;
    let (waiting_holders, open_requests) =
        if matches!(role, RecoveryRole::Holder | RecoveryRole::BreakGlass) {
            let waiting = holders(account)?
                .iter()
                .filter(|h| h.state == HolderState::Waiting)
                .count();
            let open = holder_call(account, |api, access| async move {
                api.recovery_requests(&access).await
            })?;
            (count(waiting), count(open.len()))
        } else {
            (0, 0)
        };
    Ok(RecoveryStatus {
        set_up: true,
        fingerprint: Some(fp.display()),
        qr: Some(fp.recovery_qr_payload()),
        key_changed: !server.trusted,
        role,
        waiting_holders,
        open_requests,
    })
}

/// A break-glass session for `current`, else what `GET /recovery/seed` says.
/// A break-glass seed for an earlier key is forgotten.
fn role(account: &ServerAccount, current: &PublicKeys) -> Result<RecoveryRole, HaloError> {
    let held = account.with_recovery(|m| m.break_glass.as_ref().map(|s| keys_of(s) == *current));
    match held {
        Some(true) => return Ok(RecoveryRole::BreakGlass),
        Some(false) => account.with_recovery(|m| m.break_glass = None),
        None => {}
    }
    match account.call_raw(|api, access| async move { api.my_recovery_seed(&access).await })? {
        Ok(_) => Ok(RecoveryRole::Holder),
        Err(e) if e.code() == Some(ErrorCode::NotFound) => Ok(RecoveryRole::Waiting),
        Err(e)
            if matches!(
                e.code(),
                Some(ErrorCode::NotRecoveryAdmin | ErrorCode::RecoveryNotSetUp)
            ) =>
        {
            Ok(RecoveryRole::None)
        }
        Err(e) => Err(from_client(e, &account.host())),
    }
}

/// [`ServerAccount::set_up_recovery`].
pub(crate) fn set_up(account: &ServerAccount) -> Result<String, HaloError> {
    let started = account.recovery_session()?;
    if server_key(account)?.is_some() {
        return Err(HaloError::invalid(
            "This server already has a recovery key.",
        ));
    }
    refuse_if_pinned(account)?;
    // The seed is sealed to this account's key pair when confirmed.
    account.keys_copy()?;
    let seed = RecoverySeed::generate();
    let code = seed.break_glass_code();
    account.with_current_recovery(&started, |m| {
        m.pending = Some(Pending {
            seed,
            replaces: None,
        });
    })?;
    Ok(code.to_string())
}

/// [`ServerAccount::replace_recovery_key`].
pub(crate) fn replace(account: &ServerAccount) -> Result<String, HaloError> {
    replace_with(account, || {})
}

/// [`replace`] with a test seam: `before_store` runs between the network
/// calls and keeping the seed (where a lock could happen in real life).
pub(crate) fn replace_with(
    account: &ServerAccount,
    before_store: impl FnOnce(),
) -> Result<String, HaloError> {
    let started = account.recovery_session()?;
    let current = usable_seed(account)?;
    let seed = RecoverySeed::generate();
    let code = seed.break_glass_code();
    before_store();
    account.with_current_recovery(&started, |m| {
        m.pending = Some(Pending {
            seed,
            replaces: Some(current.keys),
        });
    })?;
    Ok(code.to_string())
}

/// [`ServerAccount::confirm_break_glass_code`].
pub(crate) fn confirm(account: &ServerAccount, typed: &str) -> Result<(), HaloError> {
    confirm_with(account, typed, || {})
}

/// [`confirm`] with the test seam of [`replace_with`].
pub(crate) fn confirm_with(
    account: &ServerAccount,
    typed: &str,
    before_store: impl FnOnce(),
) -> Result<(), HaloError> {
    let started = account.recovery_session()?;
    let pending =
        account.with_recovery(|m| m.pending.as_ref().map(|p| (copy_seed(&p.seed), p.replaces)));
    let Some((seed, replaces)) = pending else {
        return Err(HaloError::invalid(
            "There's no break-glass code to confirm. Set up or replace the recovery key first.",
        ));
    };
    let typed = RecoverySeed::parse_break_glass_code(typed).map_err(|_| not_the_code())?;
    if typed.as_bytes() != seed.as_bytes() {
        return Err(not_the_code());
    }
    match replaces {
        None => upload_first(account, &seed)?,
        Some(old) => upload_successor(account, &started, &seed, &old, before_store)?,
    }
    forget_pending(account, &seed);
    Ok(())
}

/// Forgets the pending code if it is still `seed`'s.
fn forget_pending(account: &ServerAccount, seed: &RecoverySeed) {
    account.with_recovery(|m| {
        if m.pending
            .as_ref()
            .is_some_and(|p| p.seed.as_bytes() == seed.as_bytes())
        {
            m.pending = None;
        }
    });
}

/// The server says it has no recovery key, but this device pinned one for
/// the account: the server lost it or is lying, and a new first key would
/// silently replace the pin. `RecoveryKeyChanged`.
fn refuse_if_pinned(account: &ServerAccount) -> Result<(), HaloError> {
    match account.pins()?.recovery_pin()? {
        None => Ok(()),
        Some(pinned) => Err(HaloError::new(
            ErrorKind::RecoveryKeyChanged,
            format!(
                "This server says it has no recovery key, but this device saw one ({}). \
                 Ask your server administrator before setting up a new one.",
                fingerprint_of(&pinned)
            ),
            false,
        )),
    }
}

/// `PUT /recovery/key` with the seed sealed to this account; pins the key.
fn upload_first(account: &ServerAccount, seed: &RecoverySeed) -> Result<(), HaloError> {
    refuse_if_pinned(account)?;
    let me = account.keys_copy()?;
    let keys = keys_of(seed);
    let sealed =
        seal_recovery_seed(&me.public(), account.user_id(), seed).map_err(HaloError::from_vault)?;
    let request = PutRecoveryKey {
        public_x25519: Blob(keys.x25519.to_vec()),
        public_ed25519: Blob(keys.ed25519.to_vec()),
        sealed_seed: Blob(sealed),
    };
    let put = account.call_raw(|api, access| {
        let request = request.clone();
        async move { api.put_recovery_key(&access, &request).await }
    })?;
    match put {
        Ok(_) => account.pins()?.move_recovery_pin(&keys),
        Err(e) if e.code() == Some(ErrorCode::RecoveryExists) => {
            forget_pending(account, seed);
            // Pins the existing key on first sight; the outcome is the same.
            server_key(account).ok();
            Err(HaloError::invalid(
                "Another Recovery admin finished first: this server has its recovery key.",
            ))
        }
        Err(e) => Err(from_client(e, &account.host())),
    }
}

/// `POST /recovery/successor`: `new` replaces `old`, signed by the current
/// seed, sealed to every confirmed holder this device had already pinned with
/// the same keys, and to this account when it is one (spec §3.5: they were
/// already trusted). Holders seen for the first time here, or whose keys
/// changed, are left out: they wait again for an explicit share, and
/// `waiting_holders` shows them. Moves the pin.
fn upload_successor(
    account: &ServerAccount,
    started: &RecoverySession,
    new_seed: &RecoverySeed,
    old: &PublicKeys,
    before_store: impl FnOnce(),
) -> Result<(), HaloError> {
    let current = usable_seed(account)?;
    if current.keys != *old {
        forget_pending(account, new_seed);
        return Err(HaloError::invalid(
            "The recovery key changed meanwhile. Replace it again if you still need to.",
        ));
    }
    let new = keys_of(new_seed);
    let me = account.user_id();
    let mut seen = BTreeMap::new();
    let mut self_confirmed = false;
    for holder in holders(account)? {
        if holder.state != HolderState::Confirmed {
            continue;
        }
        if holder.user_id == me {
            self_confirmed = true;
            continue;
        }
        if let Some(keys) = wire_keys(&holder.public_x25519, &holder.public_ed25519) {
            seen.insert(holder.user_id, keys);
        }
    }
    // Read only: a holder first seen now is neither pinned nor trusted.
    let checks = account.pins()?.peek(&seen)?;
    let mut sealed_seeds = Vec::with_capacity(seen.len() + 1);
    for (user, keys) in &seen {
        if checks.get(user) != Some(&PinCheck::Match) {
            continue;
        }
        sealed_seeds.push(SealedSeed {
            user_id: *user,
            sealed: Blob(
                seal_recovery_seed(&to_user(keys), *user, new_seed)
                    .map_err(HaloError::from_vault)?,
            ),
        });
    }
    if self_confirmed {
        let mine = account.keys_copy()?.public();
        sealed_seeds.push(SealedSeed {
            user_id: me,
            sealed: Blob(seal_recovery_seed(&mine, me, new_seed).map_err(HaloError::from_vault)?),
        });
    }
    let statement = SuccessorStatement {
        old: current.keys,
        new,
        time: u64::try_from(now_secs()).unwrap_or(0),
    };
    let signature = current.seed.key_pair().sign(&statement.signing_message());
    let request = PostSuccessor {
        public_x25519: Blob(new.x25519.to_vec()),
        public_ed25519: Blob(new.ed25519.to_vec()),
        statement: Blob(statement.into_signed(signature).to_bytes()),
        sealed_seeds,
    };
    holder_call(account, |api, access| {
        let request = request.clone();
        async move { api.post_successor(&access, &request).await }
    })?;
    account.pins()?.move_recovery_pin(&new)?;
    if current.break_glass {
        // The session goes on with the new seed; the old proof named the old key.
        let proved = prove(account, new_seed).is_ok();
        before_store();
        // A lock or sign-out meanwhile already ended that session, and must not
        // get the seed back. The replacement itself stands either way.
        account
            .with_current_recovery(started, |m| {
                m.break_glass = proved.then(|| copy_seed(new_seed));
            })
            .ok();
    }
    Ok(())
}

/// [`ServerAccount::use_break_glass_code`].
pub(crate) fn use_break_glass(account: &ServerAccount, code: &str) -> Result<(), HaloError> {
    use_break_glass_with(account, code, || {})
}

/// [`use_break_glass`] with the test seam of [`replace_with`].
pub(crate) fn use_break_glass_with(
    account: &ServerAccount,
    code: &str,
    before_store: impl FnOnce(),
) -> Result<(), HaloError> {
    let started = account.recovery_session()?;
    let seed = RecoverySeed::parse_break_glass_code(code).map_err(break_glass_format)?;
    let server = server_key(account)?.ok_or_else(not_set_up)?;
    let typed = keys_of(&seed);
    if typed != server.keys {
        // The code is for the key this device trusts: the server moved away.
        if account.pins()?.recovery_pin()? == Some(typed) {
            return Err(key_changed(&server.keys));
        }
        return Err(HaloError::new(
            ErrorKind::BreakGlassMismatch,
            "That break-glass code isn't for this server's recovery key.",
            false,
        ));
    }
    if !server.trusted {
        return Err(key_changed(&server.keys));
    }
    prove(account, &seed)?;
    before_store();
    account.with_current_recovery(&started, |m| m.break_glass = Some(seed))
}

/// [`ServerAccount::make_me_a_holder`].
pub(crate) fn make_me_a_holder(account: &ServerAccount) -> Result<(), HaloError> {
    if !account.with_recovery(|m| m.break_glass.is_some()) {
        return Err(HaloError::new(
            ErrorKind::NotRecoveryAdmin,
            "Use the break-glass code first.",
            false,
        ));
    }
    let current = usable_seed(account)?;
    let me = account.user_id();
    let mine = account.keys_copy()?.public();
    let request = ShareSeed {
        sealed_seed: Blob(
            seal_recovery_seed(&mine, me, &current.seed).map_err(HaloError::from_vault)?,
        ),
    };
    let shared = holder_call_raw(account, |api, access| {
        let request = request.clone();
        async move { api.share_recovery_seed(&access, me, &request).await }
    })?;
    match shared {
        Ok(()) => Ok(()),
        // Already a holder.
        Err(e) if e.code() == Some(ErrorCode::Conflict) => Ok(()),
        Err(e) if e.code() == Some(ErrorCode::NotFound) => Err(HaloError::new(
            ErrorKind::NotRecoveryAdmin,
            "An admin must make you a Recovery admin first.",
            false,
        )),
        Err(e) => Err(from_client(e, &account.host())),
    }
}

/// [`ServerAccount::waiting_holders`]: pins each on first sight.
pub(crate) fn waiting_holders(account: &ServerAccount) -> Result<Vec<HolderInfo>, HaloError> {
    let waiting: Vec<(Holder, PublicKeys)> = holders(account)?
        .into_iter()
        .filter(|h| h.state == HolderState::Waiting)
        .filter_map(|h| {
            let keys = wire_keys(&h.public_x25519, &h.public_ed25519)?;
            Some((h, keys))
        })
        .collect();
    let seen: BTreeMap<Uuid, PublicKeys> = waiting.iter().map(|(h, k)| (h.user_id, *k)).collect();
    let names: HashMap<Uuid, String> = waiting
        .iter()
        .map(|(h, _)| (h.user_id, h.username.clone()))
        .collect();
    account.observe_people(&seen, &names)?;
    let pins = account.pins()?;
    waiting
        .into_iter()
        .map(|(h, keys)| {
            Ok(HolderInfo {
                user_id: h.user_id.to_string(),
                trust: trust_of(pins.get(h.user_id)?.as_ref()),
                username: h.username,
                fingerprint: fingerprint_of(&keys),
            })
        })
        .collect()
}

/// [`ServerAccount::share_recovery_key`].
pub(crate) fn share(account: &ServerAccount, user_id: &str) -> Result<(), HaloError> {
    let user = Uuid::parse_str(user_id).map_err(|_| HaloError::invalid("That isn't a user id."))?;
    let current = usable_seed(account)?;
    let not_waiting = || {
        HaloError::new(
            ErrorKind::NotFound,
            "That person isn't waiting for the recovery key.",
            false,
        )
    };
    let holder = holders(account)?
        .into_iter()
        .find(|h| h.user_id == user && h.state == HolderState::Waiting)
        .ok_or_else(not_waiting)?;
    let keys = wire_keys(&holder.public_x25519, &holder.public_ed25519).ok_or_else(not_waiting)?;
    let checks = account.observe_people(
        &BTreeMap::from([(user, keys)]),
        &HashMap::from([(user, holder.username.clone())]),
    )?;
    if checks.get(&user) == Some(&PinCheck::Changed) {
        return Err(HaloError::key_changed(&holder.username));
    }
    let request = ShareSeed {
        sealed_seed: Blob(
            seal_recovery_seed(&to_user(&keys), user, &current.seed)
                .map_err(HaloError::from_vault)?,
        ),
    };
    holder_call(account, |api, access| {
        let request = request.clone();
        async move { api.share_recovery_seed(&access, user, &request).await }
    })
}

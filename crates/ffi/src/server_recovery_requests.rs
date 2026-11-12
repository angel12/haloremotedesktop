//! Lost keys (spec 2026-11-11 §5.2–§5.4): the user's own recovery request,
//! and a Recovery admin's list of requests, approval and denial.
//!
//! # The requester
//!
//! [`request`] makes a new key pair, sends its public keys and both wraps
//! (`POST /me/recovery-request`) and keeps the private key pair in the
//! account's [`crate::server_recovery::RecoveryMemory`], but not as the
//! account's keys: the old key pair stays live until a Recovery admin
//! approves. Once the server reports the approval (the stream's
//! `recovery_request` event, or [`status`]), [`adopt_if_approved`] checks
//! that `GET /me/keypair` now holds exactly the requested public keys and
//! makes them the account's. Only then are the private bytes handed to
//! Swift for the Keychain, once, in [`RecoveryRequestInfo::private_key`].
//! Locking or signing out forgets the pending key pair; after an approval
//! the new passphrase unlocks it as usual.
//!
//! # Holders
//!
//! [`list`] remembers the keys it showed for each request. [`approve`]
//! signs a `key_reset` statement only for a request this device listed, and
//! only when the server still names exactly those keys (and, when this
//! device pinned the user, their pinned keys as the old ones), with the
//! recovery seed (a holder's own, or a break-glass session's). Then it runs
//! the holder pass ([`crate::server_recovery_pass`]) at once, so the
//! recoverable vaults come back before it returns.

use std::collections::HashMap;
use std::sync::Arc;

use halo_core_vault::{create_user_keys, fingerprint, UserKeyPair};
use halo_server_api::{
    ApproveRequest, Blob, ErrorCode, MyRecoveryRequest, RecoveryRequestBody, RequestState,
    RequestVaultState as WireVaultState,
};
use halo_vault_log::{KeyResetStatement, PublicKeys};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::KeyHandoff;
use crate::server_account::{from_client, RecoveryRequestState, ServerAccount};
use crate::server_recovery::{holder_call, to_user, usable_seed, wire_keys, ShownRequest};
use crate::server_trust::now_secs;

// --- what Swift sees -------------------------------------------------------------

/// Where one vault of the user's own recovery request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RequestVaultState {
    /// The user has access again, with the new keys.
    Recovered,
    /// A recoverable vault: a Recovery admin's app re-grants it.
    WaitingForHolder,
    /// Recovery is off: one of the vault's Managers must re-add the user.
    WaitingForManager,
}

impl From<WireVaultState> for RequestVaultState {
    fn from(s: WireVaultState) -> Self {
        match s {
            WireVaultState::Recovered => Self::Recovered,
            WireVaultState::WaitingForHolder => Self::WaitingForHolder,
            WireVaultState::WaitingForManager => Self::WaitingForManager,
        }
    }
}

/// One vault of the user's own recovery request.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RequestVaultInfo {
    /// The vault's entry on this device; `None` until it is attached
    /// (`attach_vault` with `vault_id` once it is `Recovered`).
    pub entry_id: Option<String>,
    /// The server's vault id.
    pub vault_id: String,
    /// Where it stands.
    pub state: RequestVaultState,
}

/// The user's own latest recovery request.
#[derive(Debug, Clone, uniffi::Record)]
pub struct RecoveryRequestInfo {
    /// Where the request stands.
    pub state: RecoveryRequestState,
    /// When it was made (Unix seconds).
    pub created_at: i64,
    /// When it expires unless decided (Unix seconds).
    pub expires_at: i64,
    /// The user's vaults, each as it comes back.
    pub vaults: Vec<RequestVaultInfo>,
    /// The new keys' fingerprint (six groups of five digits), for the user to
    /// compare with the one a Recovery admin sees: the requested keys while
    /// they wait on this device, the account's keys once adopted. `None` when
    /// this device doesn't know them (the request was made elsewhere, or the
    /// app restarted before approval).
    pub fingerprint: Option<String>,
    /// The requested key pair's private bytes, for the Keychain: given once,
    /// by the first call after this device adopted the keys (the server holds
    /// exactly them). `None` otherwise, and never before the approval.
    pub private_key: Option<KeyHandoff>,
}

/// An open recovery request, as a Recovery admin sees it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecoveryRequestView {
    /// The request's id; pass it to approve or deny.
    pub id: String,
    /// Who asks.
    pub username: String,
    /// When they asked (Unix seconds).
    pub created_at: i64,
    /// The device they asked from, as the server knows it.
    pub device_name: Option<String>,
    /// The address they asked from.
    pub ip: Option<String>,
    /// The new keys' fingerprint (six groups of five digits): compare it
    /// with the one on the requester's screen.
    pub fingerprint: String,
    /// Vaults a Recovery admin's app re-grants after approval.
    pub recoverable_vaults: u32,
    /// Vaults that need one of their Managers to re-add the user.
    pub manager_vaults: u32,
}

// --- the requester ---------------------------------------------------------------

/// [`ServerAccount::request_recovery`].
pub(crate) fn request(account: &ServerAccount, passphrase: &str) -> Result<String, HaloError> {
    let kdf = account.registry()?.kdf();
    let new = create_user_keys(passphrase, kdf).map_err(HaloError::from_vault)?;
    let public = new.keys.public();
    let body = RecoveryRequestBody {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        wrapped_by_passphrase: Blob(new.wrapped_by_passphrase.clone()),
        wrapped_by_recovery: Blob(new.wrapped_by_recovery.clone()),
    };
    account.call(|api, access| {
        let body = body.clone();
        async move { api.create_recovery_request(&access, &body).await }
    })?;
    account.with_recovery(|m| m.set_requested(new.keys));
    account.update_flags(|f| f.recovery_request = Some(RequestState::Open));
    Ok(new.recovery_key.display())
}

/// [`ServerAccount::recovery_request_status`].
pub(crate) fn status(account: &ServerAccount) -> Result<Option<RecoveryRequestInfo>, HaloError> {
    let Some(mine) = refresh(account)? else {
        return Ok(None);
    };
    let private_key = account
        .with_recovery(|m| m.take_adopted())
        .map(|keys| KeyHandoff {
            bytes: keys.private_bytes().to_vec(),
        });
    Ok(Some(info_of(account, &mine, private_key)))
}

/// `GET /me/recovery-request`: records where it stands and adopts the
/// requested keys once approved. Hands nothing to Swift.
fn refresh(account: &ServerAccount) -> Result<Option<MyRecoveryRequest>, HaloError> {
    let mine = match account
        .call_raw(|api, access| async move { api.my_recovery_request(&access).await })?
    {
        Ok(mine) => mine,
        Err(e) if matches!(e.code(), Some(ErrorCode::NoRequest | ErrorCode::NotFound)) => {
            account.with_recovery(|m| m.forget_requested(None));
            return Ok(None);
        }
        Err(e) => return Err(from_client(e, &account.host())),
    };
    decided(account, mine.state);
    if mine.state == RequestState::Approved {
        adopt_if_approved(account)?;
    }
    Ok(Some(mine))
}

/// Records where the request stands, and forgets the requested key pair
/// once it can never be approved.
pub(crate) fn decided(account: &ServerAccount, state: RequestState) {
    account.update_flags(|f| f.recovery_request = Some(state));
    if matches!(
        state,
        RequestState::Denied | RequestState::Cancelled | RequestState::Expired
    ) {
        account.with_recovery(|m| m.forget_requested(None));
    }
}

fn info_of(
    account: &ServerAccount,
    mine: &MyRecoveryRequest,
    private_key: Option<KeyHandoff>,
) -> RecoveryRequestInfo {
    let new_keys = account.with_recovery(|m| m.requested_public()).or_else(|| {
        (mine.state == RequestState::Approved)
            .then(|| account.keys_copy().ok().map(|k| k.public()))
            .flatten()
    });
    RecoveryRequestInfo {
        private_key,
        fingerprint: new_keys.map(|k| fingerprint(&k).display()),
        state: mine.state.into(),
        created_at: mine.created_at,
        expires_at: mine.expires_at,
        vaults: mine
            .vaults
            .iter()
            .map(|v| RequestVaultInfo {
                entry_id: account.entry_for_vault(v.vault_id),
                vault_id: v.vault_id.to_string(),
                state: v.state.into(),
            })
            .collect(),
    }
}

/// After an approval: makes the requested key pair the account's, once the
/// server's key pair is exactly it. True when adopted; false when no
/// request's keys wait on this device. The keys are taken out first, so two
/// callers never both adopt them.
pub(crate) fn adopt_if_approved(account: &ServerAccount) -> Result<bool, HaloError> {
    let Some(requested) = account.with_recovery(|m| m.take_requested()) else {
        return Ok(false);
    };
    let server = match account.fetch_key_pair() {
        Ok((_, server)) => server,
        Err(e) => {
            // Undecided: kept for the next try.
            account.with_recovery(|m| m.restore_requested(requested));
            return Err(e);
        }
    };
    if server != requested.public() {
        // The approval named these keys, so the server replaced them since
        // (an administrator's reset) or is lying: they open nothing, and are
        // dropped (taken out above).
        return Err(HaloError::new(
            ErrorKind::KeyChanged,
            "Your account's keys on the server aren't the ones you asked for. \
             Ask for recovery again.",
            false,
        ));
    }
    let copy = UserKeyPair::from_private_bytes(&requested.private_bytes())
        .map_err(HaloError::from_vault)?;
    account.with_recovery(|m| m.set_adopted(copy));
    account.adopt_keys(requested);
    Ok(true)
}

/// When this device waits for a decision on its own request: asks where it
/// stands, and adopts the requested keys once approved, on a thread of its
/// own (never the stream's). A failure is left to the next event or to
/// [`ServerAccount::recovery_request_status`].
pub(crate) fn check_in_background(account: &Arc<ServerAccount>) {
    if account.with_recovery(|m| m.requested().is_none()) {
        return;
    }
    let account = account.clone();
    let _ = std::thread::Builder::new()
        .name("halo-recovery-adopt".to_owned())
        .spawn(move || {
            // The private bytes wait for `recovery_request_status`.
            let _ = refresh(&account);
        });
}

/// [`ServerAccount::cancel_recovery_request`].
pub(crate) fn cancel(account: &ServerAccount) -> Result<(), HaloError> {
    match account
        .call_raw(|api, access| async move { api.cancel_recovery_request(&access).await })?
    {
        Ok(()) => {}
        Err(e) if e.code() == Some(ErrorCode::NoRequest) => {
            return Err(HaloError::new(
                ErrorKind::NotFound,
                "You have no open recovery request.",
                false,
            ))
        }
        Err(e) => return Err(from_client(e, &account.host())),
    }
    decided(account, RequestState::Cancelled);
    Ok(())
}

/// Whether this account has asked for recovery and waits for a decision
/// (`setup_key_pair` is refused meanwhile).
pub(crate) fn waiting(account: &ServerAccount) -> bool {
    account.with_recovery(|m| m.requested().is_some())
        || account.flags().recovery_request == Some(RequestState::Open)
}

// --- holders ---------------------------------------------------------------------

/// [`ServerAccount::recovery_requests`].
pub(crate) fn list(account: &ServerAccount) -> Result<Vec<RecoveryRequestView>, HaloError> {
    let open = holder_call(account, |api, access| async move {
        api.recovery_requests(&access).await
    })?;
    let shown: HashMap<Uuid, ShownRequest> = open
        .iter()
        .filter_map(|r| {
            Some((
                r.id,
                ShownRequest {
                    new: wire_keys(&r.public_x25519, &r.public_ed25519)?,
                    old: old_keys(r),
                },
            ))
        })
        .collect();
    account.with_recovery(|m| m.set_shown(shown));
    Ok(open
        .into_iter()
        .map(|r| RecoveryRequestView {
            id: r.id.to_string(),
            fingerprint: wire_keys(&r.public_x25519, &r.public_ed25519)
                .map(|k| fingerprint(&to_user(&k)).display())
                .unwrap_or_default(),
            username: r.username,
            created_at: r.created_at,
            device_name: r.device_name,
            ip: r.ip,
            recoverable_vaults: r.recoverable_vaults,
            manager_vaults: r.manager_vaults,
        })
        .collect())
}

fn old_keys(r: &halo_server_api::OpenRequest) -> Option<PublicKeys> {
    match (&r.old_public_x25519, &r.old_public_ed25519) {
        (Some(x), Some(e)) => wire_keys(x, e),
        _ => None,
    }
}

fn keys_changed_since_shown() -> HaloError {
    HaloError::new(
        ErrorKind::KeyChanged,
        "This request's keys changed since Halo showed it. Nothing was approved; \
         check the request again with the person.",
        false,
    )
}

fn request_id(id: &str) -> Result<Uuid, HaloError> {
    Uuid::parse_str(id).map_err(|_| HaloError::not_found())
}

/// [`ServerAccount::approve_recovery_request`].
pub(crate) fn approve(account: &ServerAccount, id: &str) -> Result<(), HaloError> {
    let id = request_id(id)?;
    let Some(shown) = account.with_recovery(|m| m.shown(id)) else {
        return Err(HaloError::new(
            ErrorKind::NotFound,
            "Halo hasn't shown that request. Look at the requests again.",
            false,
        ));
    };
    // Passes wait until this approval and its own pass are done, so the
    // progress and what was refused are this call's.
    let passes = &account.follow().holders;
    let _running = passes.run_lock();
    let current = usable_seed(account)?;
    let open = holder_call(account, |api, access| async move {
        api.recovery_requests(&access).await
    })?;
    let request = open.into_iter().find(|r| r.id == id).ok_or_else(|| {
        HaloError::new(
            ErrorKind::NotFound,
            "That recovery request isn't open any more.",
            false,
        )
    })?;
    if request.user_id == account.user_id() {
        return Err(HaloError::not_allowed(
            "Another Recovery admin must approve your own request.",
        ));
    }
    // Exactly the keys whose fingerprint was shown, or nothing is signed.
    let new = wire_keys(&request.public_x25519, &request.public_ed25519)
        .ok_or_else(keys_changed_since_shown)?;
    let old = old_keys(&request);
    if new != shown.new || old != shown.old {
        return Err(keys_changed_since_shown());
    }
    let old = old.ok_or_else(|| {
        HaloError::invalid(
            "This person has no keys to reset. A server administrator approves it in the web admin.",
        )
    })?;
    // The keys this device knows the person by are the ones being reset.
    if let Some(pin) = account.pins()?.get(request.user_id)? {
        if wire_keys(&pin.x25519, &pin.ed25519) != Some(old) {
            return Err(HaloError::key_changed(&request.username));
        }
    }
    let statement = KeyResetStatement {
        request_id: request.id,
        user_id: request.user_id,
        old,
        new,
        time: u64::try_from(now_secs()).unwrap_or(0),
    };
    let signature = current.seed.key_pair().sign(&statement.signing_message());
    let approval = ApproveRequest {
        statement: Blob(statement.into_signed(signature).to_bytes()),
    };
    holder_call(account, |api, access| {
        let approval = approval.clone();
        async move { api.approve_recovery_request(&access, id, &approval).await }
    })?;
    drop(current);
    match crate::server_recovery_pass::run_held(account) {
        Some(refused) => Err(refused),
        None => Ok(()),
    }
}

/// [`ServerAccount::deny_recovery_request`].
pub(crate) fn deny(account: &ServerAccount, id: &str) -> Result<(), HaloError> {
    let id = request_id(id)?;
    holder_call(account, |api, access| async move {
        api.deny_recovery_request(&access, id).await
    })
}

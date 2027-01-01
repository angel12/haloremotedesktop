//! One server's tokens: the access token in memory, the refresh token
//! rotated through a single-flight refresh.
//!
//! The server rotates the refresh token on every refresh and treats reuse of
//! a spent one as theft (it revokes the device), except that the token just
//! rotated away is accepted again once within 60 seconds. So:
//!
//! - refreshes are serialized, one at a time per server;
//! - the new refresh token goes to the [`TokenSink`] (the app's Keychain)
//!   *before* the new access token is used; a save that fails keeps both in
//!   memory, unused, and is retried before the next use;
//! - the request and the save run in a spawned task that owns the token
//!   state, so a caller that is cancelled mid-refresh (a vault worker being
//!   stopped) can't lose a rotated token;
//! - a refresh whose outcome is unknown (timeout, dropped connection) is
//!   retried with the same token, with backoff, only while the server's grace
//!   window can still accept it ([`RefreshTiming`]).

use std::sync::Arc;
use std::time::Duration;

use halo_server_api::{ErrorCode, RequestState, SessionSettings, SignInResponse};
use tokio::sync::{watch, Mutex, OwnedMutexGuard};
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::{ApiClient, ClientError};

/// Where the rotated refresh token is persisted. Called on the sync runtime,
/// never with a lock the app could need; must return only after the token
/// is durably stored.
pub trait TokenSink: Send + Sync {
    fn save_refresh_token(&self, token: &str) -> Result<(), String>;
}

/// The codes after which the device must sign in again: the server's list
/// plus `directory_disabled` (the directory no longer lets the account in).
fn ends_session(code: ErrorCode) -> bool {
    code.requires_sign_in() || code == ErrorCode::DirectoryDisabled
}

/// What the last sign-in or refresh said about the account's recovery state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountFlags {
    /// An administrator reset the user's keys: a new key pair is needed.
    pub keys_reset: bool,
    /// The user may act as a recovery administrator.
    pub recovery_admin: bool,
    /// The state of the user's latest recovery request, if any.
    pub recovery_request: Option<RequestState>,
}

/// An access token is renewed this long before its lifetime ends.
const EARLY: Duration = Duration::from_secs(60);

/// How refreshes are timed. [`RefreshTiming::default`] fits the server's 60 s
/// grace for the previous token; tests shorten it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshTiming {
    /// One `/auth/refresh` request, connect to last byte.
    pub request_timeout: Duration,
    /// Every retry of one refresh is sent within this long of the first send.
    pub window: Duration,
    /// The first retry delay; doubles after each unknown outcome.
    pub backoff: Duration,
}

impl Default for RefreshTiming {
    fn default() -> Self {
        RefreshTiming {
            request_timeout: Duration::from_secs(15),
            window: Duration::from_secs(50),
            backoff: Duration::from_secs(1),
        }
    }
}

// Independent of the token mutex, which is held across network retries.
// Never hold this lock across I/O or while acquiring another lock.
#[derive(Default)]
struct Revocation(std::sync::Mutex<Option<Option<ErrorCode>>>);

impl Revocation {
    fn state(&self) -> std::sync::MutexGuard<'_, Option<Option<ErrorCode>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record(&self, reason: Option<ErrorCode>) {
        self.state().get_or_insert(reason);
    }
}

struct Tokens {
    save_failed: watch::Sender<bool>,
    refresh: Zeroizing<String>,
    /// The refresh token still has to reach the sink; the access token that
    /// came with it waits here until it has.
    unsaved: Option<(Zeroizing<String>, Instant)>,
    access: Option<(Zeroizing<String>, Instant)>,
    settings: Option<SessionSettings>,
    revocation: Arc<Revocation>,
    /// The last refresh gave up without knowing whether the server rotated
    /// (and when): the next one waits a backoff before presenting the token.
    outcome_unknown_at: Option<Instant>,
    /// The server's directory was down at the last refresh: until then
    /// callers get `DirectoryUnavailable` without another request.
    directory_down_until: Option<Instant>,
}

/// One device's session with one server.
pub struct Session {
    api: ApiClient,
    sink: Arc<dyn TokenSink>,
    tokens: Arc<Mutex<Tokens>>,
    revocation: Arc<Revocation>,
    pub(crate) save_failed: watch::Receiver<bool>,
    timing: RefreshTiming,
    /// A copy of the latest settings, readable without waiting for a refresh.
    last_settings: Arc<std::sync::Mutex<Option<SessionSettings>>>,
    /// A copy of the latest account flags, like `last_settings`.
    last_flags: Arc<std::sync::Mutex<Option<AccountFlags>>>,
}

fn lifetime(settings: &SessionSettings) -> Duration {
    let ttl = Duration::from_secs(settings.access_ttl_secs.max(1));
    if ttl > EARLY * 2 {
        ttl - EARLY
    } else {
        ttl / 2
    }
}

fn save_pending(sink: &dyn TokenSink, t: &mut Tokens) -> Result<(), ClientError> {
    if t.unsaved.is_some() {
        let result = sink.save_refresh_token(&t.refresh);
        if *t.save_failed.borrow() != result.is_err() {
            t.save_failed.send_replace(result.is_err());
        }
        result.map_err(ClientError::Persist)?;
        t.access = t.unsaved.take();
    }
    Ok(())
}

/// The refresh itself, run in its own task while holding the token state.
/// `stale`: the access token a caller saw refused (skip the refresh if it was
/// already replaced).
async fn refresh_task(
    api: ApiClient,
    sink: Arc<dyn TokenSink>,
    timing: RefreshTiming,
    last_settings: Arc<std::sync::Mutex<Option<SessionSettings>>>,
    last_flags: Arc<std::sync::Mutex<Option<AccountFlags>>>,
    mut t: OwnedMutexGuard<Tokens>,
    stale: Option<String>,
) -> Result<Zeroizing<String>, ClientError> {
    if let Some(reason) = *t.revocation.state() {
        return Err(ClientError::SignedOut(reason));
    }
    save_pending(sink.as_ref(), &mut t)?;
    if let Some((access, until)) = &t.access {
        let replaced = stale.as_deref().is_some_and(|s| s != access.as_str());
        if replaced || (stale.is_none() && Instant::now() < *until) {
            return Ok(access.clone());
        }
    }
    if t.directory_down_until
        .is_some_and(|until| Instant::now() < until)
    {
        return Err(ClientError::DirectoryUnavailable);
    }
    if let Some(at) = t.outcome_unknown_at {
        // Don't hammer a server whose answer we never saw.
        tokio::time::sleep_until(at + timing.backoff).await;
    }
    let api = api.with_timeout(timing.request_timeout);
    let first_send = Instant::now();
    let mut delay = timing.backoff;
    let reply = loop {
        if let Some(reason) = *t.revocation.state() {
            return Err(ClientError::SignedOut(reason));
        }
        match api.refresh(&t.refresh).await {
            Ok(reply) => break reply,
            Err(e) if e.is_offline() => {
                // The server may have rotated: the same token is accepted
                // again only within the grace window.
                t.outcome_unknown_at = Some(Instant::now());
                if Instant::now() + delay >= first_send + timing.window {
                    return Err(e);
                }
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            // The server's directory is down: nothing was rotated, the token
            // is still good. Keep the session and let the caller back off.
            Err(e) if e.code() == Some(ErrorCode::DirectoryUnavailable) => {
                t.directory_down_until = Some(Instant::now() + timing.backoff);
                return Err(ClientError::DirectoryUnavailable);
            }
            Err(e) if e.code().is_some_and(ends_session) => {
                t.access = None;
                t.revocation.record(e.code());
                return Err(ClientError::SignedOut(e.code()));
            }
            Err(e) => return Err(e),
        }
    };
    if let Some(reason) = *t.revocation.state() {
        return Err(ClientError::SignedOut(reason));
    }
    t.outcome_unknown_at = None;
    t.directory_down_until = None;
    t.refresh = Zeroizing::new(reply.refresh);
    t.access = None;
    t.settings = Some(reply.settings);
    *last_settings.lock().unwrap_or_else(|e| e.into_inner()) = Some(reply.settings);
    *last_flags.lock().unwrap_or_else(|e| e.into_inner()) = Some(AccountFlags {
        keys_reset: reply.keys_reset,
        recovery_admin: reply.recovery_admin,
        recovery_request: reply.recovery_request,
    });
    let access = Zeroizing::new(reply.access);
    // Persist before use: until the sink has it, the new access token stays unused.
    t.unsaved = Some((access.clone(), Instant::now() + lifetime(&reply.settings)));
    save_pending(sink.as_ref(), &mut t)?;
    Ok(access)
}

impl Session {
    fn new(
        api: ApiClient,
        sink: Arc<dyn TokenSink>,
        tokens: Tokens,
        settings: Option<SessionSettings>,
        flags: Option<AccountFlags>,
    ) -> Self {
        Session {
            api,
            sink,
            save_failed: tokens.save_failed.subscribe(),
            revocation: tokens.revocation.clone(),
            tokens: Arc::new(Mutex::new(tokens)),
            timing: RefreshTiming::default(),
            last_settings: Arc::new(std::sync::Mutex::new(settings)),
            last_flags: Arc::new(std::sync::Mutex::new(flags)),
        }
    }

    /// A session from a stored refresh token (app launch). The first call refreshes.
    pub fn resume(api: ApiClient, refresh: String, sink: Arc<dyn TokenSink>) -> Self {
        let tokens = Tokens {
            save_failed: watch::channel(false).0,
            refresh: Zeroizing::new(refresh),
            unsaved: None,
            access: None,
            settings: None,
            revocation: Arc::default(),
            outcome_unknown_at: None,
            directory_down_until: None,
        };
        Session::new(api, sink, tokens, None, None)
    }

    /// A session right after sign-in. The caller has already stored
    /// `signed_in.refresh` (it gets it from the response).
    pub fn signed_in(api: ApiClient, signed_in: &SignInResponse, sink: Arc<dyn TokenSink>) -> Self {
        let tokens = Tokens {
            save_failed: watch::channel(false).0,
            refresh: Zeroizing::new(signed_in.refresh.clone()),
            unsaved: None,
            access: Some((
                Zeroizing::new(signed_in.access.clone()),
                Instant::now() + lifetime(&signed_in.settings),
            )),
            settings: Some(signed_in.settings),
            revocation: Arc::default(),
            outcome_unknown_at: None,
            directory_down_until: None,
        };
        Session::new(
            api,
            sink,
            tokens,
            Some(signed_in.settings),
            Some(AccountFlags {
                keys_reset: signed_in.keys_reset,
                recovery_admin: signed_in.recovery_admin,
                recovery_request: signed_in.recovery_request,
            }),
        )
    }

    /// Replaces the refresh timing (tests).
    pub fn with_refresh_timing(mut self, timing: RefreshTiming) -> Self {
        self.timing = timing;
        self
    }

    pub fn api(&self) -> &ApiClient {
        &self.api
    }

    /// The session policy from the last token response.
    pub async fn settings(&self) -> Option<SessionSettings> {
        self.tokens.lock().await.settings
    }

    /// [`Self::settings`] without waiting for a refresh in progress.
    pub fn last_settings(&self) -> Option<SessionSettings> {
        *self.last_settings.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The account's recovery flags from the last token response (`None`
    /// for a resumed session until its first refresh).
    pub fn last_flags(&self) -> Option<AccountFlags> {
        *self.last_flags.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the remembered account flags, such as when the stream says
    /// the recovery request moved on. The next token response replaces them
    /// with the server's.
    pub fn update_flags(&self, change: impl FnOnce(&mut AccountFlags)) {
        let mut flags = self.last_flags.lock().unwrap_or_else(|e| e.into_inner());
        change(flags.get_or_insert_with(AccountFlags::default));
    }

    pub async fn is_signed_out(&self) -> bool {
        self.revocation.state().is_some()
    }

    /// Serialize a short local state change with confirmed sign-out. Acquire
    /// this guard last and drop it before callbacks, I/O or further locking.
    pub fn signed_in_guard(&self) -> Result<impl Drop + '_, ClientError> {
        let state = self.revocation.state();
        if let Some(reason) = *state {
            return Err(ClientError::SignedOut(reason));
        }
        Ok(state)
    }

    /// True while the last refresh gave up without an answer: the server may
    /// already have rotated the token this device holds.
    pub async fn refresh_outcome_unknown(&self) -> bool {
        self.tokens.lock().await.outcome_unknown_at.is_some()
    }

    /// Retire this device locally, even when remote sign-out failed. Captured
    /// grants must stop working before the account sweeps its current vaults.
    pub fn invalidate(&self) {
        self.revocation.record(None);
    }

    /// Forgets the tokens: every later call fails with `SignedOut`.
    pub async fn mark_signed_out(&self, reason: Option<ErrorCode>) {
        self.revocation.record(reason);
        self.tokens.lock().await.access = None;
    }

    async fn refresh(&self, stale: Option<String>) -> Result<Zeroizing<String>, ClientError> {
        let guard = self.tokens.clone().lock_owned().await;
        let task = tokio::spawn(refresh_task(
            self.api.clone(),
            self.sink.clone(),
            self.timing,
            self.last_settings.clone(),
            self.last_flags.clone(),
            guard,
            stale,
        ));
        task.await
            .map_err(|_| ClientError::Protocol("the token refresh stopped unexpectedly".into()))?
    }

    /// A current access token, refreshing first when there is none or it is
    /// about to expire.
    pub async fn access(&self) -> Result<Zeroizing<String>, ClientError> {
        {
            let mut t = self.tokens.lock().await;
            if let Some(reason) = *t.revocation.state() {
                return Err(ClientError::SignedOut(reason));
            }
            save_pending(self.sink.as_ref(), &mut t)?;
            if let Some((access, until)) = &t.access {
                if Instant::now() < *until {
                    return Ok(access.clone());
                }
            }
        }
        self.refresh(None).await
    }

    /// Refreshes because `stale` was refused (401). If another caller already
    /// replaced it, that token is returned without a second refresh.
    pub async fn refresh_after(&self, stale: &str) -> Result<Zeroizing<String>, ClientError> {
        self.refresh(Some(stale.to_owned())).await
    }

    /// Runs `call` with an access token; on `unauthorized` refreshes once and
    /// retries. A refused refresh is `SignedOut`.
    pub async fn call<T, F, Fut>(&self, call: F) -> Result<T, ClientError>
    where
        F: Fn(Zeroizing<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ClientError>>,
    {
        let access = self.access().await?;
        let result = match call(access.clone()).await {
            Err(e) if e.code() == Some(ErrorCode::Unauthorized) => {
                let fresh = self.refresh_after(&access).await?;
                call(fresh).await
            }
            other => other,
        };
        match result {
            Err(e) if e.code().is_some_and(ends_session) => {
                self.mark_signed_out(e.code()).await;
                Err(ClientError::SignedOut(e.code()))
            }
            other => other,
        }
    }
}

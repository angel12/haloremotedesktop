//! Typed calls to `/api/v1` (one connection per request, like the app's
//! other HTTP clients). Every reply's `Halo-Api` header is checked: a newer
//! major version is [`ClientError::UpdateRequired`].

use std::time::Duration;

use halo_server_api::{
    ActivityPage, ApiError, ApiVersion, AppendLogRequest, AppendLogResponse, ApproveRequest,
    Challenge, ChallengeAnswer, ChangePasswordRequest, ChangesResponse, CommitRotationRequest,
    CommitRotationResponse, CreateVaultRequest, DeviceRename, EnrolTotpRequest, EnrolmentInfo,
    ErrorCode, GroupsResponse, Holder, InviteInfo, KeyPair, LeaveRequest, LogResponse,
    ManagerPendingRecover, MembersResponse, MyRecoveryRequest, MySeed, OpenRequest,
    PassphraseUpdate, PendingGrantsResponse, PendingRecover, PostSuccessor, PushRequest,
    PushResponse, PutEscrow, PutRecoveryKey, RecoverRequest, RecoveryKeyInfo, RecoveryKeyUpdate,
    RecoveryMaterial, RecoveryRequestBody, RefreshRequest, RefreshResponse, RulesResponse,
    ShareSeed, SignInRequest, SignInResponse, StageRequest, StartRotationRequest,
    StartRotationResponse, UsersResponse, VaultList, VaultSummary, API_VERSION, API_VERSION_HEADER,
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::transport::connect;
use crate::{ClientError, ServerUrl};

/// Default limit for one request, connect to last byte.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest reply accepted (a full `/changes` page is far smaller).
const MAX_REPLY: usize = 64 * 1024 * 1024;

/// Percent-encodes `value` for a query string (everything but unreserved
/// characters, byte by byte).
fn query_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Aborts the connection task when the request is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A server's `/api/v1`, without any token state (see [`crate::Session`]).
#[derive(Debug, Clone)]
pub struct ApiClient {
    url: ServerUrl,
    timeout: Duration,
}

/// What `POST /auth/signin` answered: a session, or what a directory or
/// TOTP-protected account still has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInAnswer {
    SignedIn(SignInResponse),
    /// 401 `totp_required`: ask for the authenticator code and send it again.
    TotpRequired,
    /// 401 `totp_enrolment_required`: show the secret, then
    /// [`ApiClient::enrol_totp`] with the first code.
    TotpEnrolment(EnrolmentInfo),
}

/// A raw reply: status and body, after the version check.
struct Reply {
    status: u16,
    body: Bytes,
}

impl ApiClient {
    pub fn new(url: ServerUrl) -> Self {
        ApiClient {
            url,
            timeout: REQUEST_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn url(&self) -> &ServerUrl {
        &self.url
    }

    async fn send(
        &self,
        method: Method,
        route: &str,
        bearer: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, ClientError> {
        tokio::time::timeout(self.timeout, self.send_once(method, route, bearer, body))
            .await
            .map_err(|_| ClientError::Unreachable("timed out".into()))?
    }

    async fn send_once(
        &self,
        method: Method,
        route: &str,
        bearer: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> Result<Reply, ClientError> {
        let io = connect(&self.url, self.timeout).await?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
            .await
            .map_err(|e| ClientError::Unreachable(e.to_string()))?;
        let _connection = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));
        let mut request = Request::builder()
            .method(method)
            .uri(self.url.api_path(route))
            .header(HOST, self.url.host_header())
            .header(ACCEPT, "application/json")
            .header(CONNECTION, "close");
        if let Some(token) = bearer {
            let header = Zeroizing::new(format!("Bearer {token}"));
            let mut value = HeaderValue::from_str(&header)
                .map_err(|_| ClientError::Protocol("token isn't valid in a header".into()))?;
            value.set_sensitive(true);
            request = request.header(AUTHORIZATION, value);
        }
        if body.is_some() {
            request = request.header(CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|_| ClientError::Protocol("bad request".into()))?;
        let reply = sender
            .send_request(request)
            .await
            .map_err(|e| ClientError::Unreachable(e.to_string()))?;
        let status = reply.status().as_u16();
        let version = reply
            .headers()
            .get(API_VERSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<ApiVersion>().ok());
        if let Some(server) = version {
            if !API_VERSION.is_compatible_with(server) {
                return Err(ClientError::UpdateRequired(server));
            }
        }
        let body = Limited::new(reply.into_body(), MAX_REPLY)
            .collect()
            .await
            .map_err(|_| ClientError::Unreachable("the reply was cut short".into()))?
            .to_bytes();
        if (200..300).contains(&status) {
            return Ok(Reply { status, body });
        }
        // Only a Halo error (JSON with the Halo-Api header) speaks for the
        // server: a proxy's own 404 or 403 must never read as "vault gone".
        let halo_error = version
            .is_some()
            .then(|| serde_json::from_slice::<ApiError>(&body).ok())
            .flatten();
        match halo_error {
            Some(error) => Err(ClientError::Api { status, error }),
            None if matches!(status, 502..=504) => {
                Err(ClientError::Unreachable(format!("HTTP {status}")))
            }
            None => Err(ClientError::Protocol(format!(
                "HTTP {status} without a Halo reply (a proxy in between?)"
            ))),
        }
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        route: &str,
        bearer: Option<&str>,
        body: Option<&impl Serialize>,
    ) -> Result<T, ClientError> {
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let reply = self.send(method, route, bearer, body).await?;
        serde_json::from_slice(&reply.body)
            .map_err(|e| ClientError::Protocol(format!("HTTP {}: {e}", reply.status)))
    }

    async fn empty(
        &self,
        method: Method,
        route: &str,
        bearer: Option<&str>,
        body: Option<&impl Serialize>,
    ) -> Result<(), ClientError> {
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.send(method, route, bearer, body).await.map(|_| ())
    }

    /// `POST /auth/signin`.
    pub async fn sign_in(&self, request: &SignInRequest) -> Result<SignInResponse, ClientError> {
        self.json(Method::POST, "/auth/signin", None, Some(request))
            .await
    }

    /// `POST /auth/signin`, with the two "one more step" answers typed instead
    /// of errors. Any other failure is the same error [`Self::sign_in`] gives.
    pub async fn sign_in_answer(
        &self,
        request: &SignInRequest,
    ) -> Result<SignInAnswer, ClientError> {
        match self.sign_in(request).await {
            Ok(response) => Ok(SignInAnswer::SignedIn(response)),
            Err(ClientError::Api { error, .. }) if error.code == ErrorCode::TotpRequired => {
                Ok(SignInAnswer::TotpRequired)
            }
            Err(ClientError::Api { error, status })
                if error.code == ErrorCode::TotpEnrolmentRequired =>
            {
                match error.enrolment {
                    Some(info) => Ok(SignInAnswer::TotpEnrolment(*info)),
                    None => Err(ClientError::Api { status, error }),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// `POST /auth/signin/enrol`: confirms the first code of a new secret.
    /// `enrolment_expired` is [`ClientError::Api`] (start over).
    pub async fn enrol_totp(
        &self,
        request: &EnrolTotpRequest,
    ) -> Result<SignInResponse, ClientError> {
        self.json(Method::POST, "/auth/signin/enrol", None, Some(request))
            .await
    }

    /// `POST /auth/refresh`. The presented token is spent on success.
    pub async fn refresh(&self, refresh: &str) -> Result<RefreshResponse, ClientError> {
        let body = RefreshRequest {
            refresh: refresh.to_owned(),
        };
        self.json(Method::POST, "/auth/refresh", None, Some(&body))
            .await
    }

    /// `POST /auth/signout`: revokes the calling device.
    pub async fn sign_out(&self, access: &str) -> Result<(), ClientError> {
        self.empty(Method::POST, "/auth/signout", Some(access), None::<&()>)
            .await
    }

    /// `GET /invite/{token}`.
    pub async fn invite(&self, token: &str) -> Result<InviteInfo, ClientError> {
        if !token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(ClientError::Protocol("not an invite token".into()));
        }
        self.json(Method::GET, &format!("/invite/{token}"), None, None::<&()>)
            .await
    }

    /// `POST /me/password`.
    pub async fn change_password(
        &self,
        access: &str,
        request: &ChangePasswordRequest,
    ) -> Result<(), ClientError> {
        self.empty(Method::POST, "/me/password", Some(access), Some(request))
            .await
    }

    /// `PATCH /me/device`: renames this device.
    pub async fn rename_device(&self, access: &str, name: &str) -> Result<(), ClientError> {
        let body = DeviceRename {
            name: name.to_owned(),
        };
        self.empty(Method::PATCH, "/me/device", Some(access), Some(&body))
            .await
    }

    /// `GET /me/keypair`; `None` when the user has none yet.
    pub async fn key_pair(&self, access: &str) -> Result<Option<KeyPair>, ClientError> {
        match self
            .json(Method::GET, "/me/keypair", Some(access), None::<&()>)
            .await
        {
            Ok(pair) => Ok(Some(pair)),
            Err(e) if e.code() == Some(ErrorCode::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `PUT /me/keypair`: 409 (`Conflict`) when another device set one up first.
    pub async fn put_key_pair(&self, access: &str, pair: &KeyPair) -> Result<(), ClientError> {
        self.empty(Method::PUT, "/me/keypair", Some(access), Some(pair))
            .await
    }

    /// `POST /me/keypair/passphrase`.
    pub async fn update_passphrase_wrap(
        &self,
        access: &str,
        update: &PassphraseUpdate,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            "/me/keypair/passphrase",
            Some(access),
            Some(update),
        )
        .await
    }

    /// `GET /vaults`.
    pub async fn vaults(&self, access: &str) -> Result<VaultList, ClientError> {
        self.json(Method::GET, "/vaults", Some(access), None::<&()>)
            .await
    }

    /// `POST /vaults`.
    pub async fn create_vault(
        &self,
        access: &str,
        request: &CreateVaultRequest,
    ) -> Result<VaultSummary, ClientError> {
        self.json(Method::POST, "/vaults", Some(access), Some(request))
            .await
    }

    /// `DELETE /vaults/{v}`.
    pub async fn delete_vault(&self, access: &str, vault: Uuid) -> Result<(), ClientError> {
        self.empty(
            Method::DELETE,
            &format!("/vaults/{vault}"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /vaults/{v}/changes?cursor=&limit=`.
    pub async fn changes(
        &self,
        access: &str,
        vault: Uuid,
        cursor: u64,
        limit: u32,
    ) -> Result<ChangesResponse, ClientError> {
        let page: ChangesResponse = self
            .json(
                Method::GET,
                &format!("/vaults/{vault}/changes?cursor={cursor}&limit={limit}"),
                Some(access),
                None::<&()>,
            )
            .await?;
        if page.more && page.next_cursor <= cursor {
            return Err(ClientError::Protocol(
                "changes page has more results but its cursor did not advance".into(),
            ));
        }
        Ok(page)
    }

    /// `POST /vaults/{v}/records`.
    pub async fn push(
        &self,
        access: &str,
        vault: Uuid,
        request: &PushRequest,
    ) -> Result<PushResponse, ClientError> {
        self.json(
            Method::POST,
            &format!("/vaults/{vault}/records"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /users?q=`: members of the server whose name starts with `query`
    /// (case-insensitive, at most 50, only users who have a key pair).
    pub async fn users(&self, access: &str, query: &str) -> Result<UsersResponse, ClientError> {
        self.json(
            Method::GET,
            &format!("/users?q={}", query_escape(query)),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /vaults/{v}/log`: the membership log's signed entries, in order.
    /// With `after`, only those with a `seq` above it.
    pub async fn log(
        &self,
        access: &str,
        vault: Uuid,
        after: Option<u64>,
    ) -> Result<LogResponse, ClientError> {
        let route = match after {
            Some(seq) => format!("/vaults/{vault}/log?after={seq}"),
            None => format!("/vaults/{vault}/log"),
        };
        self.json(Method::GET, &route, Some(access), None::<&()>)
            .await
    }

    /// `GET /directory/groups?q=`: at most 50 groups whose name starts with
    /// `query`. `no_directory` (404) when the server has none enabled.
    pub async fn directory_groups(
        &self,
        access: &str,
        query: &str,
    ) -> Result<GroupsResponse, ClientError> {
        self.json(
            Method::GET,
            &format!("/directory/groups?q={}", query_escape(query)),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /vaults/{v}/rules`: the vault's group rules with display data.
    pub async fn rules(&self, access: &str, vault: Uuid) -> Result<RulesResponse, ClientError> {
        self.json(
            Method::GET,
            &format!("/vaults/{vault}/rules"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /vaults/{v}/pending-grants` (Managers only).
    pub async fn pending_grants(
        &self,
        access: &str,
        vault: Uuid,
    ) -> Result<PendingGrantsResponse, ClientError> {
        self.json(
            Method::GET,
            &format!("/vaults/{vault}/pending-grants"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /vaults/{v}/members`.
    pub async fn members(&self, access: &str, vault: Uuid) -> Result<MembersResponse, ClientError> {
        self.json(
            Method::GET,
            &format!("/vaults/{vault}/members"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `POST /vaults/{v}/log`: appends one signed entry, with the new
    /// member's sealed keys for an `add` or a widening `change`. A stale
    /// entry is `log_conflict` ([`ClientError::log_head`] is the server's head).
    pub async fn append_log(
        &self,
        access: &str,
        vault: Uuid,
        request: &AppendLogRequest,
    ) -> Result<AppendLogResponse, ClientError> {
        self.json(
            Method::POST,
            &format!("/vaults/{vault}/log"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `POST /vaults/{v}/leave`: the caller's own signed `remove`.
    pub async fn leave(
        &self,
        access: &str,
        vault: Uuid,
        request: &LeaveRequest,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            &format!("/vaults/{vault}/leave"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `POST /vaults/{v}/rotations`: opens a staged key rotation.
    pub async fn start_rotation(
        &self,
        access: &str,
        vault: Uuid,
        request: &StartRotationRequest,
    ) -> Result<StartRotationResponse, ClientError> {
        self.json(
            Method::POST,
            &format!("/vaults/{vault}/rotations"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `PUT /vaults/{v}/rotations/{r}/records`: stages resealed records.
    pub async fn stage_records(
        &self,
        access: &str,
        vault: Uuid,
        rotation: Uuid,
        request: &StageRequest,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::PUT,
            &format!("/vaults/{vault}/rotations/{rotation}/records"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `POST /vaults/{v}/rotations/{r}/commit`. `changed_since_stage` carries
    /// the stale ids ([`ClientError::ids`]).
    pub async fn commit_rotation(
        &self,
        access: &str,
        vault: Uuid,
        rotation: Uuid,
        request: &CommitRotationRequest,
    ) -> Result<CommitRotationResponse, ClientError> {
        self.json(
            Method::POST,
            &format!("/vaults/{vault}/rotations/{rotation}/commit"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `DELETE /vaults/{v}/rotations/{r}`: abandons the rotation.
    pub async fn abandon_rotation(
        &self,
        access: &str,
        vault: Uuid,
        rotation: Uuid,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::DELETE,
            &format!("/vaults/{vault}/rotations/{rotation}"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /recovery/key`: the server's current Recovery Key and its
    /// successor chain; `recovery_not_set_up` (404) before the first one.
    pub async fn recovery_key(&self, access: &str) -> Result<RecoveryKeyInfo, ClientError> {
        self.json(Method::GET, "/recovery/key", Some(access), None::<&()>)
            .await
    }

    /// `PUT /recovery/key`: a flagged user sets up the first key and becomes
    /// its first confirmed holder; `recovery_exists` (409) afterwards.
    pub async fn put_recovery_key(
        &self,
        access: &str,
        request: &PutRecoveryKey,
    ) -> Result<RecoveryKeyInfo, ClientError> {
        self.json(Method::PUT, "/recovery/key", Some(access), Some(request))
            .await
    }

    /// `POST /recovery/successor` (holder): replaces the key by the one a
    /// signed successor statement names.
    pub async fn post_successor(
        &self,
        access: &str,
        request: &PostSuccessor,
    ) -> Result<RecoveryKeyInfo, ClientError> {
        self.json(
            Method::POST,
            "/recovery/successor",
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /recovery/holders` (holder): every flagged user, confirmed or
    /// waiting, with their public keys.
    pub async fn recovery_holders(&self, access: &str) -> Result<Vec<Holder>, ClientError> {
        self.json(Method::GET, "/recovery/holders", Some(access), None::<&()>)
            .await
    }

    /// `PUT /recovery/holders/{user}` (holder): shares the seed with a
    /// waiting Recovery admin.
    pub async fn share_recovery_seed(
        &self,
        access: &str,
        user: Uuid,
        request: &ShareSeed,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::PUT,
            &format!("/recovery/holders/{user}"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /recovery/seed`: the caller's seed sealed to their own key.
    pub async fn my_recovery_seed(&self, access: &str) -> Result<MySeed, ClientError> {
        self.json(Method::GET, "/recovery/seed", Some(access), None::<&()>)
            .await
    }

    /// `POST /recovery/challenge`: a break-glass nonce to sign.
    pub async fn recovery_challenge(&self, access: &str) -> Result<Challenge, ClientError> {
        self.json(
            Method::POST,
            "/recovery/challenge",
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `POST /recovery/challenge/answer`: the Recovery Key's proof, bound to
    /// this access token.
    pub async fn answer_recovery_challenge(
        &self,
        access: &str,
        answer: &ChallengeAnswer,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            "/recovery/challenge/answer",
            Some(access),
            Some(answer),
        )
        .await
    }

    /// `POST /me/recovery-request`: asks to recover the account with fresh
    /// keys; `request_pending` (409) when one is open.
    pub async fn create_recovery_request(
        &self,
        access: &str,
        request: &RecoveryRequestBody,
    ) -> Result<MyRecoveryRequest, ClientError> {
        self.json(
            Method::POST,
            "/me/recovery-request",
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /me/recovery-request`: the caller's latest request.
    pub async fn my_recovery_request(
        &self,
        access: &str,
    ) -> Result<MyRecoveryRequest, ClientError> {
        self.json(
            Method::GET,
            "/me/recovery-request",
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `DELETE /me/recovery-request`: cancels the open request.
    pub async fn cancel_recovery_request(&self, access: &str) -> Result<(), ClientError> {
        self.empty(
            Method::DELETE,
            "/me/recovery-request",
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /recovery/requests` (holder): the open requests.
    pub async fn recovery_requests(&self, access: &str) -> Result<Vec<OpenRequest>, ClientError> {
        self.json(Method::GET, "/recovery/requests", Some(access), None::<&()>)
            .await
    }

    /// `POST /recovery/requests/{id}/approve` (holder): with the signed
    /// `key_reset` statement.
    pub async fn approve_recovery_request(
        &self,
        access: &str,
        id: Uuid,
        request: &ApproveRequest,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            &format!("/recovery/requests/{id}/approve"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `POST /recovery/requests/{id}/deny` (holder).
    pub async fn deny_recovery_request(&self, access: &str, id: Uuid) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            &format!("/recovery/requests/{id}/deny"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `GET /recovery/pending` (holder): members waiting to be re-granted
    /// into recoverable vaults.
    pub async fn recovery_pending(&self, access: &str) -> Result<Vec<PendingRecover>, ClientError> {
        self.json(Method::GET, "/recovery/pending", Some(access), None::<&()>)
            .await
    }

    /// `GET /recovery/vaults/{v}/material?user=` (holder): the log, escrow
    /// and key-reset statement needed to re-grant `user` into `vault`.
    pub async fn recovery_material(
        &self,
        access: &str,
        vault: Uuid,
        user: Uuid,
    ) -> Result<RecoveryMaterial, ClientError> {
        self.json(
            Method::GET,
            &format!("/recovery/vaults/{vault}/material?user={user}"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `POST /recovery/vaults/{v}/recover` (holder): the signed `recover`
    /// entry with the member's new grant.
    pub async fn post_recovery_recover(
        &self,
        access: &str,
        vault: Uuid,
        request: &RecoverRequest,
    ) -> Result<AppendLogResponse, ClientError> {
        self.json(
            Method::POST,
            &format!("/recovery/vaults/{vault}/recover"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /vaults/{v}/pending-recovers` (Managers only).
    pub async fn manager_pending_recovers(
        &self,
        access: &str,
        vault: Uuid,
    ) -> Result<Vec<ManagerPendingRecover>, ClientError> {
        self.json(
            Method::GET,
            &format!("/vaults/{vault}/pending-recovers"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `PUT /vaults/{v}/escrow` (Manager): turns recovery on or refreshes the
    /// escrow, with the signed log entry that records it.
    pub async fn put_escrow(
        &self,
        access: &str,
        vault: Uuid,
        request: &PutEscrow,
    ) -> Result<AppendLogResponse, ClientError> {
        self.json(
            Method::PUT,
            &format!("/vaults/{vault}/escrow"),
            Some(access),
            Some(request),
        )
        .await
    }

    /// `GET /users/{id}/key-reset`: the statement of the user's latest
    /// approved recovery.
    pub async fn key_reset_of(
        &self,
        access: &str,
        user: Uuid,
    ) -> Result<ApproveRequest, ClientError> {
        self.json(
            Method::GET,
            &format!("/users/{user}/key-reset"),
            Some(access),
            None::<&()>,
        )
        .await
    }

    /// `POST /me/keypair/recovery`: replaces only the Recovery Key wrap.
    pub async fn update_recovery_wrap(
        &self,
        access: &str,
        update: &RecoveryKeyUpdate,
    ) -> Result<(), ClientError> {
        self.empty(
            Method::POST,
            "/me/keypair/recovery",
            Some(access),
            Some(update),
        )
        .await
    }

    /// `GET /me/activity?before=`: the caller's own audit events, newest
    /// first; `before` is the lowest `seq` already seen.
    pub async fn activity(
        &self,
        access: &str,
        before: Option<u64>,
    ) -> Result<ActivityPage, ClientError> {
        let route = match before {
            Some(seq) => format!("/me/activity?before={seq}"),
            None => "/me/activity".to_owned(),
        };
        self.json(Method::GET, &route, Some(access), None::<&()>)
            .await
    }
}

use serde::{Deserialize, Serialize};

use crate::{EnrolmentInfo, LogHead, VaultSummary};

/// Every error body: `{ "code": "...", "message": "..." }`, plus a field
/// some codes carry: `retry_after` (seconds) when throttled or locked out,
/// `head` with `cursor_ahead`, `vault` with `vault_exists`, `log_head` with
/// `log_conflict`, `ids` with `changed_since_stage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    /// Human-readable English; clients key off `code`, never the message.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
    /// With `cursor_ahead`: the vault's latest `seq` (0 if it has none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<u64>,
    /// With `vault_exists`: the caller's existing vault, as `POST /vaults`
    /// would have returned it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<Box<VaultSummary>>,
    /// With `log_conflict`: the log's current head. (Not `head`, which
    /// `cursor_ahead` already uses for a record `seq`.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_head: Option<Box<LogHead>>,
    /// With `changed_since_stage`: the records that are missing from the
    /// staged set or changed since they were staged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
    /// With `totp_enrolment_required`: the secret to enrol and the token to
    /// finish with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrolment: Option<Box<EnrolmentInfo>>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ApiError {
            code,
            message: message.into(),
            retry_after: None,
            head: None,
            vault: None,
            log_head: None,
            ids: None,
            enrolment: None,
        }
    }
}

/// Stable error codes. New codes may appear in a minor version; clients map
/// unknown ones to [`ErrorCode::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 400: malformed JSON, bad field values, wrong query parameters.
    BadRequest,
    /// 400: a password below the minimum length.
    WeakPassword,
    /// 400: more than [`crate::MAX_BATCH_RECORDS`] records in one push.
    TooManyRecords,
    /// 401: wrong username, password or TOTP code.
    InvalidCredentials,
    /// 401: missing, unknown or expired access token.
    Unauthorized,
    /// 401: unknown refresh token.
    InvalidToken,
    /// 401: a refresh token that was already rotated; the device is now revoked.
    RefreshReused,
    /// 401: the device was signed out or revoked.
    DeviceRevoked,
    /// 401: the device was idle past the server's idle limit.
    IdleExpired,
    /// 403: the account is disabled.
    UserDisabled,
    /// 403: the caller may not do this (e.g. delete a vault it doesn't own).
    Forbidden,
    /// 404: no such vault, record or key pair (or not visible to the caller).
    NotFound,
    /// 404: the invite link is unknown, used or expired.
    InviteInvalid,
    /// 409: the key pair already exists.
    Conflict,
    /// 409: `POST /vaults` for a live vault the caller owns; the body's
    /// `vault` holds it (resume an interrupted move).
    VaultExists,
    /// 409: `POST /vaults` for an id that belongs to someone else's vault
    /// (live or deleted). Pick a new id.
    VaultIdUnavailable,
    /// 409: `/changes` with a cursor past the vault's latest `seq` (the
    /// server was restored from a backup). The body's `head` is the latest
    /// `seq`; reset the cursor to 0 and pull everything again.
    CursorAhead,
    /// 409: a log append whose `seq` or previous hash doesn't continue the
    /// log; the body's `log_head` is the current head. Fetch the log, redo.
    LogConflict,
    /// 409: the log has entries the server cannot find (a gap or a backup
    /// restored to an older state).
    LogMissing,
    /// 400: the entry or log doesn't verify; the message names the
    /// `halo-vault-log` error.
    LogInvalid,
    /// 409: an entry's public keys differ from the server's keys for that user.
    KeyMismatch,
    /// 409: the change would leave a vault with members but no Manager.
    LastManager,
    /// 409: the credentials-all key is still derived from the vault key and
    /// the change asks for `Selected` or `None`: rotate first.
    RotationRequired,
    /// 409: another rotation of this vault is open.
    RotationOpen,
    /// 409: a rotation commit where live records are missing from the staged
    /// set or changed since staging, or a staging request naming ids that are
    /// not live non-overlay records of the vault; the body's `ids` lists them.
    ChangedSinceStage,
    /// 404: the user is not a member of the vault.
    NotAMember,
    /// 413: request body over [`crate::MAX_BODY_BYTES`], or a rotation
    /// staging more envelope bytes in total than it may (the larger of 256 MiB
    /// and twice the vault's live envelope bytes).
    PayloadTooLarge,
    /// 429: too many failures from this address or for this username.
    Throttled,
    /// 429: five wrong TOTP codes; the username is locked for 15 minutes.
    TotpLocked,
    /// 401: a directory account must give its TOTP code (none was sent).
    TotpRequired,
    /// 401: a directory account must enrol TOTP first; the body's `enrolment`
    /// carries the secret and token for `POST /auth/signin/enrol`.
    TotpEnrolmentRequired,
    /// 401: the enrolment token is unknown or expired; sign in again.
    EnrolmentExpired,
    /// 503: the directory server cannot be reached; `retry_after` is set.
    DirectoryUnavailable,
    /// 401: the directory no longer lets this account sign in (disabled,
    /// removed, or outside the required group).
    DirectoryDisabled,
    /// 409: the password of a directory account is managed by the directory.
    PasswordManagedByDirectory,
    /// 404: the server has no directory configured (or it is switched off).
    NoDirectory,
    /// 404: no Recovery Key is set up on this server.
    RecoveryNotSetUp,
    /// 409: a Recovery Key already exists.
    RecoveryExists,
    /// 403: the caller is not a recovery administrator.
    NotRecoveryAdmin,
    /// 409: the user already has an open recovery request.
    RequestPending,
    /// 404: the user has no (open) recovery request.
    NoRequest,
    /// 404 (there is no 410 arm): the recovery request has expired.
    RequestExpired,
    /// 400: a signed statement does not verify.
    StatementInvalid,
    /// 409: the change needs escrow material that was not sent.
    EscrowRequired,
    /// 400: the escrow material is malformed or does not match.
    EscrowInvalid,
    /// 409: the user's keys were reset by recovery; `PUT /me/keypair` is refused.
    KeysReset,
    /// 404: there is no pending recover for this vault and user.
    NoPendingRecover,
    /// 500.
    Internal,
    /// 503: the database doesn't answer.
    Unavailable,
    /// A code this client doesn't know (sent by a newer server).
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// The HTTP status the server sends with this code.
    pub fn http_status(self) -> u16 {
        match self {
            ErrorCode::BadRequest
            | ErrorCode::WeakPassword
            | ErrorCode::TooManyRecords
            | ErrorCode::LogInvalid
            | ErrorCode::StatementInvalid
            | ErrorCode::EscrowInvalid => 400,
            ErrorCode::InvalidCredentials
            | ErrorCode::Unauthorized
            | ErrorCode::InvalidToken
            | ErrorCode::RefreshReused
            | ErrorCode::DeviceRevoked
            | ErrorCode::IdleExpired
            | ErrorCode::TotpRequired
            | ErrorCode::TotpEnrolmentRequired
            | ErrorCode::EnrolmentExpired
            | ErrorCode::DirectoryDisabled => 401,
            ErrorCode::UserDisabled | ErrorCode::Forbidden | ErrorCode::NotRecoveryAdmin => 403,
            ErrorCode::NotFound
            | ErrorCode::InviteInvalid
            | ErrorCode::NotAMember
            | ErrorCode::NoDirectory
            | ErrorCode::RecoveryNotSetUp
            | ErrorCode::NoRequest
            | ErrorCode::RequestExpired
            | ErrorCode::NoPendingRecover => 404,
            ErrorCode::Conflict
            | ErrorCode::VaultExists
            | ErrorCode::VaultIdUnavailable
            | ErrorCode::CursorAhead
            | ErrorCode::LogConflict
            | ErrorCode::LogMissing
            | ErrorCode::KeyMismatch
            | ErrorCode::LastManager
            | ErrorCode::RotationRequired
            | ErrorCode::RotationOpen
            | ErrorCode::ChangedSinceStage
            | ErrorCode::PasswordManagedByDirectory
            | ErrorCode::RecoveryExists
            | ErrorCode::RequestPending
            | ErrorCode::EscrowRequired
            | ErrorCode::KeysReset => 409,
            ErrorCode::PayloadTooLarge => 413,
            ErrorCode::Throttled | ErrorCode::TotpLocked => 429,
            ErrorCode::Internal | ErrorCode::Unknown => 500,
            ErrorCode::Unavailable | ErrorCode::DirectoryUnavailable => 503,
        }
    }

    /// True for the codes after which the app must sign in again.
    pub fn requires_sign_in(self) -> bool {
        matches!(
            self,
            ErrorCode::InvalidToken
                | ErrorCode::RefreshReused
                | ErrorCode::DeviceRevoked
                | ErrorCode::IdleExpired
                | ErrorCode::UserDisabled
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_body_shape() {
        let err = ApiError::new(ErrorCode::NotFound, "no such vault");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            serde_json::json!({ "code": "not_found", "message": "no such vault" })
        );
        let locked = ApiError {
            retry_after: Some(900),
            ..ApiError::new(ErrorCode::TotpLocked, "locked")
        };
        let text = serde_json::to_string(&locked).unwrap();
        assert!(text.contains("\"code\":\"totp_locked\""));
        assert!(text.contains("\"retry_after\":900"));
        assert_eq!(serde_json::from_str::<ApiError>(&text).unwrap(), locked);
    }

    #[test]
    fn codes_are_stable_snake_case() {
        let all = [
            (ErrorCode::BadRequest, "bad_request", 400),
            (ErrorCode::WeakPassword, "weak_password", 400),
            (ErrorCode::TooManyRecords, "too_many_records", 400),
            (ErrorCode::InvalidCredentials, "invalid_credentials", 401),
            (ErrorCode::Unauthorized, "unauthorized", 401),
            (ErrorCode::InvalidToken, "invalid_token", 401),
            (ErrorCode::RefreshReused, "refresh_reused", 401),
            (ErrorCode::DeviceRevoked, "device_revoked", 401),
            (ErrorCode::IdleExpired, "idle_expired", 401),
            (ErrorCode::UserDisabled, "user_disabled", 403),
            (ErrorCode::Forbidden, "forbidden", 403),
            (ErrorCode::NotFound, "not_found", 404),
            (ErrorCode::InviteInvalid, "invite_invalid", 404),
            (ErrorCode::Conflict, "conflict", 409),
            (ErrorCode::VaultExists, "vault_exists", 409),
            (ErrorCode::VaultIdUnavailable, "vault_id_unavailable", 409),
            (ErrorCode::CursorAhead, "cursor_ahead", 409),
            (ErrorCode::LogConflict, "log_conflict", 409),
            (ErrorCode::LogMissing, "log_missing", 409),
            (ErrorCode::LogInvalid, "log_invalid", 400),
            (ErrorCode::KeyMismatch, "key_mismatch", 409),
            (ErrorCode::LastManager, "last_manager", 409),
            (ErrorCode::RotationRequired, "rotation_required", 409),
            (ErrorCode::RotationOpen, "rotation_open", 409),
            (ErrorCode::ChangedSinceStage, "changed_since_stage", 409),
            (ErrorCode::NotAMember, "not_a_member", 404),
            (ErrorCode::PayloadTooLarge, "payload_too_large", 413),
            (ErrorCode::Throttled, "throttled", 429),
            (ErrorCode::TotpLocked, "totp_locked", 429),
            (ErrorCode::TotpRequired, "totp_required", 401),
            (
                ErrorCode::TotpEnrolmentRequired,
                "totp_enrolment_required",
                401,
            ),
            (ErrorCode::EnrolmentExpired, "enrolment_expired", 401),
            (
                ErrorCode::DirectoryUnavailable,
                "directory_unavailable",
                503,
            ),
            (ErrorCode::DirectoryDisabled, "directory_disabled", 401),
            (
                ErrorCode::PasswordManagedByDirectory,
                "password_managed_by_directory",
                409,
            ),
            (ErrorCode::NoDirectory, "no_directory", 404),
            (ErrorCode::RecoveryNotSetUp, "recovery_not_set_up", 404),
            (ErrorCode::RecoveryExists, "recovery_exists", 409),
            (ErrorCode::NotRecoveryAdmin, "not_recovery_admin", 403),
            (ErrorCode::RequestPending, "request_pending", 409),
            (ErrorCode::NoRequest, "no_request", 404),
            (ErrorCode::RequestExpired, "request_expired", 404),
            (ErrorCode::StatementInvalid, "statement_invalid", 400),
            (ErrorCode::EscrowRequired, "escrow_required", 409),
            (ErrorCode::EscrowInvalid, "escrow_invalid", 400),
            (ErrorCode::KeysReset, "keys_reset", 409),
            (ErrorCode::NoPendingRecover, "no_pending_recover", 404),
            (ErrorCode::Internal, "internal", 500),
            (ErrorCode::Unavailable, "unavailable", 503),
        ];
        for (code, text, status) in all {
            assert_eq!(serde_json::to_value(code).unwrap(), text);
            assert_eq!(
                serde_json::from_value::<ErrorCode>(text.into()).unwrap(),
                code
            );
            assert_eq!(code.http_status(), status, "{text}");
        }
    }

    #[test]
    fn conflict_bodies_carry_head_or_vault() {
        let ahead = ApiError {
            head: Some(42),
            ..ApiError::new(ErrorCode::CursorAhead, "cursor is ahead")
        };
        let value = serde_json::to_value(&ahead).unwrap();
        assert_eq!(value["code"], "cursor_ahead");
        assert_eq!(value["head"], 42);
        assert!(value.get("vault").is_none() && value.get("retry_after").is_none());
        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), ahead);

        let summary = crate::VaultSummary {
            id: uuid::Uuid::from_u128(9),
            owner_id: uuid::Uuid::from_u128(3),
            created_at: 10,
            grant: crate::Grant {
                role: crate::Role::Manager,
                scope: crate::Scope::All,
                key_id: 1,
                cak_key_id: 1,
                wrapped_vk: crate::Blob(vec![7; 4]),
                wrapped_cak: None,
                wrapped_cks: vec![],
            },
            log_head: None,
            rotation_due: false,
        };
        let exists = ApiError {
            vault: Some(Box::new(summary)),
            ..ApiError::new(ErrorCode::VaultExists, "you already have this vault")
        };
        let value = serde_json::to_value(&exists).unwrap();
        assert_eq!(value["code"], "vault_exists");
        assert_eq!(value["vault"]["grant"]["role"], "manager");
        assert!(value.get("head").is_none());
        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), exists);
    }

    #[test]
    fn log_conflict_and_changed_since_stage_bodies() {
        let conflict = ApiError {
            log_head: Some(Box::new(LogHead {
                seq: 4,
                hash: crate::Blob(vec![1; 32]),
            })),
            ..ApiError::new(ErrorCode::LogConflict, "the log moved")
        };
        let value = serde_json::to_value(&conflict).unwrap();
        assert_eq!(value["log_head"]["seq"], 4);
        assert!(value.get("head").is_none() && value.get("ids").is_none());
        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), conflict);

        let changed = ApiError {
            ids: Some(vec!["a".into(), "b".into()]),
            ..ApiError::new(ErrorCode::ChangedSinceStage, "records changed")
        };
        let value = serde_json::to_value(&changed).unwrap();
        assert_eq!(value["ids"], serde_json::json!(["a", "b"]));
        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), changed);
    }

    #[test]
    fn directory_error_bodies() {
        let unavailable = ApiError {
            retry_after: Some(30),
            ..ApiError::new(ErrorCode::DirectoryUnavailable, "directory down")
        };
        let value = serde_json::to_value(&unavailable).unwrap();
        assert_eq!(value["code"], "directory_unavailable");
        assert_eq!(value["retry_after"], 30);
        assert!(value.get("enrolment").is_none());

        let enrol = ApiError {
            enrolment: Some(Box::new(EnrolmentInfo {
                token: "t".into(),
                secret_base32: "S".into(),
                otpauth_uri: "otpauth://x".into(),
            })),
            ..ApiError::new(ErrorCode::TotpEnrolmentRequired, "enrol")
        };
        let value = serde_json::to_value(&enrol).unwrap();
        assert_eq!(
            value["enrolment"],
            serde_json::json!({ "token": "t", "secret_base32": "S", "otpauth_uri": "otpauth://x" })
        );
        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), enrol);
        let secret = ApiError {
            enrolment: Some(Box::new(EnrolmentInfo {
                token: "tok-SECRET".into(),
                secret_base32: "SECRETBASE32".into(),
                otpauth_uri: "otpauth://totp/x?secret=SECRETBASE32".into(),
            })),
            ..ApiError::new(ErrorCode::TotpEnrolmentRequired, "enrol")
        };
        let debug = format!("{secret:?}");
        assert!(!debug.contains("SECRET"), "{debug}");
    }

    #[test]
    fn unknown_codes_from_a_newer_server_still_parse() {
        let err: ApiError = serde_json::from_str(r#"{"code":"brand_new","message":"x"}"#).unwrap();
        assert_eq!(err.code, ErrorCode::Unknown);
    }

    #[test]
    fn sign_in_again_codes() {
        assert!(ErrorCode::RefreshReused.requires_sign_in());
        assert!(ErrorCode::UserDisabled.requires_sign_in());
        assert!(!ErrorCode::Unauthorized.requires_sign_in());
        assert!(!ErrorCode::Throttled.requires_sign_in());
    }
}

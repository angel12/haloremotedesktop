use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Blob, RequestState};

const REDACTED: &str = "<redacted>";

/// The device being registered at sign-in, as shown in the web admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    /// Free text, e.g. `"macOS"` or `"iOS"`.
    pub platform: String,
}

/// `POST /auth/signin`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInRequest {
    pub username: String,
    pub password: String,
    /// The current 6-digit TOTP code. Empty (or absent) when none is given:
    /// a directory account that must enrol, or a first attempt.
    #[serde(default)]
    pub totp: String,
    pub device: DeviceInfo,
}

impl fmt::Debug for SignInRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInRequest")
            .field("username", &self.username)
            .field("password", &REDACTED)
            .field("totp", &REDACTED)
            .field("device", &self.device)
            .finish()
    }
}

/// Session policy sent with every token response; the app enforces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSettings {
    /// Access-token lifetime, which is also the re-check interval.
    pub access_ttl_secs: u64,
    /// Devices idle longer than this must sign in again; `None` = never.
    pub idle_limit_days: Option<u32>,
    /// Ask for the Halo passphrase every N days even with biometrics; `None` = off.
    pub passphrase_every_days: Option<u32>,
}

/// `POST /auth/signin` → 200.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInResponse {
    pub device_id: Uuid,
    /// The caller's user id: the client binds sealed vault keys to it.
    pub user_id: Uuid,
    pub refresh: String,
    pub access: String,
    /// When `access` expires (Unix seconds).
    pub expires_at: i64,
    pub settings: SessionSettings,
    pub has_keypair: bool,
    /// Where the account lives; `Local` when a server omits it.
    #[serde(default)]
    pub source: AccountSource,
    /// The user's keys were reset by recovery and need a new key pair flow.
    #[serde(default)]
    pub keys_reset: bool,
    /// The user may act as a recovery administrator.
    #[serde(default)]
    pub recovery_admin: bool,
    /// The state of the user's latest recovery request, if any.
    #[serde(default)]
    pub recovery_request: Option<RequestState>,
}

impl fmt::Debug for SignInResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInResponse")
            .field("device_id", &self.device_id)
            .field("user_id", &self.user_id)
            .field("refresh", &REDACTED)
            .field("access", &REDACTED)
            .field("expires_at", &self.expires_at)
            .field("settings", &self.settings)
            .field("has_keypair", &self.has_keypair)
            .field("source", &self.source)
            .field("keys_reset", &self.keys_reset)
            .field("recovery_admin", &self.recovery_admin)
            .field("recovery_request", &self.recovery_request)
            .finish()
    }
}

/// `POST /auth/refresh`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh: String,
}

impl fmt::Debug for RefreshRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshRequest")
            .field("refresh", &REDACTED)
            .finish()
    }
}

/// `POST /auth/refresh` → 200. After rotation, the immediately previous token
/// can be retried once within the grace period if the reply was lost. Any
/// other detected reuse of a retired refresh token revokes the device.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshResponse {
    pub refresh: String,
    pub access: String,
    pub expires_at: i64,
    pub settings: SessionSettings,
    /// Where the account lives; `Local` when a server omits it.
    #[serde(default)]
    pub source: AccountSource,
    /// The user's keys were reset by recovery and need a new key pair flow.
    #[serde(default)]
    pub keys_reset: bool,
    /// The user may act as a recovery administrator.
    #[serde(default)]
    pub recovery_admin: bool,
    /// The state of the user's latest recovery request, if any.
    #[serde(default)]
    pub recovery_request: Option<RequestState>,
}

impl fmt::Debug for RefreshResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshResponse")
            .field("refresh", &REDACTED)
            .field("access", &REDACTED)
            .field("expires_at", &self.expires_at)
            .field("settings", &self.settings)
            .field("source", &self.source)
            .field("keys_reset", &self.keys_reset)
            .field("recovery_admin", &self.recovery_admin)
            .field("recovery_request", &self.recovery_request)
            .finish()
    }
}

/// Where an account lives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    /// A Halo account with its own password.
    #[default]
    Local,
    /// An account whose password the LDAP / Active Directory server checks.
    Ldap,
}

/// What a `totp_enrolment_required` error carries so the app can show the
/// QR code and finish with [`EnrolTotpRequest`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolmentInfo {
    /// Short-lived token to send back in [`EnrolTotpRequest`].
    pub token: String,
    /// The new TOTP secret, unpadded base32.
    pub secret_base32: String,
    /// `otpauth://` URI for the QR code.
    pub otpauth_uri: String,
}

impl fmt::Debug for EnrolmentInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnrolmentInfo { <redacted> }")
    }
}

/// `POST /auth/signin/enrol` → 200 [`SignInResponse`]: confirm the first code
/// of a freshly generated secret and sign in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolTotpRequest {
    pub enrolment_token: String,
    pub totp: String,
    pub device: DeviceInfo,
}

impl fmt::Debug for EnrolTotpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrolTotpRequest")
            .field("enrolment_token", &REDACTED)
            .field("totp", &REDACTED)
            .field("device", &self.device)
            .finish()
    }
}

/// `GET /invite/{token}` → 200: who the invite is for, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteInfo {
    pub username: String,
    /// The server's `public_url`.
    pub server: String,
}

/// `POST /me/password`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub current: String,
    pub new: String,
    pub totp: String,
}

impl fmt::Debug for ChangePasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChangePasswordRequest { <redacted> }")
    }
}

/// `GET /me/keypair` → 200 and `PUT /me/keypair` body: the user's public keys
/// and both wraps of the private halves. All opaque to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPair {
    /// 32 bytes.
    pub public_x25519: Blob,
    /// 32 bytes.
    pub public_ed25519: Blob,
    pub wrapped_by_passphrase: Blob,
    pub wrapped_by_recovery: Blob,
}

/// `PATCH /me/device`: renames the calling device (as shown in the web
/// admin). Same rules as at sign-in: trimmed, at most 100 characters, empty
/// becomes "Unnamed device".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRename {
    pub name: String,
}

/// `POST /me/keypair/passphrase`: replaces `wrapped_by_passphrase` only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassphraseUpdate {
    pub wrapped_by_passphrase: Blob,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings() -> SessionSettings {
        SessionSettings {
            access_ttl_secs: 3600,
            idle_limit_days: Some(30),
            passphrase_every_days: None,
        }
    }

    #[test]
    fn sign_in_request_matches_the_spec_shape() {
        let wire = json!({
            "username": "ada", "password": "pw", "totp": "123456",
            "device": { "name": "Ada's Mac", "platform": "macOS" }
        });
        let req: SignInRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(req.device.platform, "macOS");
        assert_eq!(serde_json::to_value(&req).unwrap(), wire);
        let debug = format!("{req:?}");
        assert!(!debug.contains("pw\"") && !debug.contains("123456"));
    }

    #[test]
    fn sign_in_response_round_trips_and_redacts_tokens() {
        let resp = SignInResponse {
            device_id: Uuid::from_u128(1),
            user_id: Uuid::from_u128(2),
            refresh: "r-secret".into(),
            access: "a-secret".into(),
            expires_at: 1_700_000_000,
            settings: settings(),
            has_keypair: false,
            source: AccountSource::Ldap,
            keys_reset: true,
            recovery_admin: true,
            recovery_request: Some(RequestState::Open),
        };
        let value = serde_json::to_value(&resp).unwrap();
        assert_eq!(value["settings"]["passphrase_every_days"], json!(null));
        assert_eq!(value["settings"]["idle_limit_days"], json!(30));
        assert_eq!(value["has_keypair"], json!(false));
        assert_eq!(value["source"], json!("ldap"));
        assert_eq!(value["keys_reset"], json!(true));
        assert_eq!(value["recovery_admin"], json!(true));
        assert_eq!(value["recovery_request"], json!("open"));
        assert_eq!(
            serde_json::from_value::<SignInResponse>(value).unwrap(),
            resp
        );
        let debug = format!("{resp:?}");
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn refresh_types_round_trip() {
        let req = RefreshRequest {
            refresh: "tok".into(),
        };
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            json!({ "refresh": "tok" })
        );
        assert!(!format!("{req:?}").contains("tok"));
        let resp = RefreshResponse {
            refresh: "r".into(),
            access: "a".into(),
            expires_at: 5,
            settings: settings(),
            source: AccountSource::Local,
            keys_reset: false,
            recovery_admin: false,
            recovery_request: None,
        };
        assert_eq!(
            serde_json::to_value(&resp).unwrap()["source"],
            json!("local")
        );
        let text = serde_json::to_string(&resp).unwrap();
        assert_eq!(
            serde_json::from_str::<RefreshResponse>(&text).unwrap(),
            resp
        );
    }

    #[test]
    fn totp_and_source_default_when_absent() {
        let req: SignInRequest = serde_json::from_value(json!({
            "username": "ada", "password": "pw",
            "device": { "name": "Mac", "platform": "macOS" }
        }))
        .unwrap();
        assert_eq!(req.totp, "");
        let resp: SignInResponse = serde_json::from_value(json!({
            "device_id": Uuid::from_u128(1), "user_id": Uuid::from_u128(2),
            "refresh": "r", "access": "a", "expires_at": 1,
            "settings": { "access_ttl_secs": 1, "idle_limit_days": null, "passphrase_every_days": null },
            "has_keypair": true
        }))
        .unwrap();
        assert_eq!(resp.source, AccountSource::Local);
        let refresh: RefreshResponse = serde_json::from_value(json!({
            "refresh": "r", "access": "a", "expires_at": 1,
            "settings": { "access_ttl_secs": 1, "idle_limit_days": null, "passphrase_every_days": null }
        }))
        .unwrap();
        assert_eq!(refresh.source, AccountSource::Local);
    }

    #[test]
    fn enrolment_types_pin_their_shape_and_redact() {
        let info = EnrolmentInfo {
            token: "tok-secret".into(),
            secret_base32: "JBSWY3DP".into(),
            otpauth_uri: "otpauth://totp/Halo:ada?secret=JBSWY3DP".into(),
        };
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            json!({
                "token": "tok-secret", "secret_base32": "JBSWY3DP",
                "otpauth_uri": "otpauth://totp/Halo:ada?secret=JBSWY3DP"
            })
        );
        assert!(!format!("{info:?}").contains("JBSWY3DP"));
        let wire = json!({
            "enrolment_token": "tok-secret", "totp": "123456",
            "device": { "name": "Mac", "platform": "macOS" }
        });
        let req: EnrolTotpRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&req).unwrap(), wire);
        let debug = format!("{req:?}");
        assert!(!debug.contains("tok-secret") && !debug.contains("123456"));
        assert_eq!(
            serde_json::to_value(AccountSource::Ldap).unwrap(),
            json!("ldap")
        );
        assert_eq!(
            serde_json::to_value(AccountSource::Local).unwrap(),
            json!("local")
        );
    }

    #[test]
    fn key_pair_and_password_types_round_trip() {
        let pair = KeyPair {
            public_x25519: Blob(vec![1; 32]),
            public_ed25519: Blob(vec![2; 32]),
            wrapped_by_passphrase: Blob(vec![3; 80]),
            wrapped_by_recovery: Blob(vec![4; 80]),
        };
        let text = serde_json::to_string(&pair).unwrap();
        assert_eq!(serde_json::from_str::<KeyPair>(&text).unwrap(), pair);
        let update = PassphraseUpdate {
            wrapped_by_passphrase: Blob(vec![9; 4]),
        };
        let text = serde_json::to_string(&update).unwrap();
        assert_eq!(
            serde_json::from_str::<PassphraseUpdate>(&text).unwrap(),
            update
        );
        let change: ChangePasswordRequest =
            serde_json::from_value(json!({ "current": "old", "new": "newer", "totp": "000000" }))
                .unwrap();
        assert_eq!(change.new, "newer");
        assert!(!format!("{change:?}").contains("old"));
        let rename: DeviceRename = serde_json::from_value(json!({ "name": "Desk Mac" })).unwrap();
        assert_eq!(rename.name, "Desk Mac");
        let invite = InviteInfo {
            username: "ada".into(),
            server: "https://halo.example".into(),
        };
        assert_eq!(
            serde_json::to_value(&invite).unwrap(),
            json!({ "username": "ada", "server": "https://halo.example" })
        );
    }
}

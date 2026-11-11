//! Account checks for the Halo server: argon2id password hashes, TOTP
//! (RFC 6238), opaque tokens stored as SHA-256 hashes, sign-in throttling
//! policy, and the [`IdentitySource`] trait with its [`Local`] implementation.
//!
//! Everything here is pure: no database, no clock. Callers pass `now` (Unix
//! seconds) in.
#![forbid(unsafe_code)]

mod error;
mod identity;
mod password;
mod throttle;
mod token;
mod totp;

pub use error::AuthError;
pub use identity::{check_totp, IdentitySource, Local, StoredCredentials, TotpCheck, Verdict};
pub use password::{
    check_password_strength, PasswordHasher, PasswordParams, MAX_PASSWORD_LEN, MIN_PASSWORD_LEN,
};
pub use throttle::{ThrottlePolicy, ThrottleState, SIGN_IN_BACKOFF, TOTP_LOCKOUT};
pub use token::{
    hash_token, invite_is_usable, new_token, NewToken, TokenHash, INVITE_TTL_SECS, TOKEN_BYTES,
};
pub use totp::{
    hotp, otpauth_uri, totp_at, verify_totp, TotpSecret, TOTP_DIGITS, TOTP_SECRET_BYTES,
    TOTP_STEP_SECS,
};

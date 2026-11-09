#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("passwords need at least {min} characters")]
    WeakPassword { min: usize },
    #[error("password is too long")]
    PasswordTooLong,
    #[error("password hashing failed: {0}")]
    Hash(String),
    #[error("not a valid TOTP secret")]
    InvalidSecret,
}

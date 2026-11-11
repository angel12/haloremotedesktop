use halo_server_api::{ApiError, ApiVersion, ErrorCode, LogHead};

/// Why a call to the server failed. Messages never contain tokens,
/// passwords or key material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// DNS, TCP, timeouts, a dropped connection, or a proxy saying the
    /// server is down (502/503/504 without a Halo error body).
    #[error("can't reach the server ({0})")]
    Unreachable(String),
    /// The TLS certificate isn't trusted by this device.
    #[error("the server's certificate isn't trusted: {0}")]
    Certificate(String),
    /// The server speaks a newer major API version: sync pauses.
    #[error("the server needs a newer version of Halo (API {0})")]
    UpdateRequired(ApiVersion),
    /// The server answered with a Halo error.
    #[error("{}", .error.message)]
    Api { status: u16, error: ApiError },
    /// A reply that isn't what the API describes.
    #[error("unexpected reply from the server: {0}")]
    Protocol(String),
    /// The device must sign in again (refresh refused, or signed out here).
    #[error("signed out of the server")]
    SignedOut(Option<ErrorCode>),
    /// The server's directory (LDAP/AD) can't be reached, so it couldn't
    /// re-check this account at refresh. The session and its refresh token
    /// are kept (the token wasn't spent): retry later; vaults keep working
    /// from the local copy.
    #[error("can't reach the directory")]
    DirectoryUnavailable,
    /// A rotated refresh token couldn't be saved; it is kept in memory and
    /// saving is retried before the next use.
    #[error("couldn't save the server sign-in: {0}")]
    Persist(String),
}

impl ClientError {
    /// The Halo error code, for [`ClientError::Api`].
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            ClientError::Api { error, .. } => Some(error.code),
            _ => None,
        }
    }

    /// With `log_conflict`: the server's current log head.
    pub fn log_head(&self) -> Option<&LogHead> {
        match self {
            ClientError::Api { error, .. } => error.log_head.as_deref(),
            _ => None,
        }
    }

    /// With `changed_since_stage`: the records that changed or are missing.
    pub fn ids(&self) -> Option<&[String]> {
        match self {
            ClientError::Api { error, .. } => error.ids.as_deref(),
            _ => None,
        }
    }

    /// The server's database is busy (503 `unavailable`): worth retrying
    /// with backoff, like a dropped connection.
    pub fn is_unavailable(&self) -> bool {
        self.code() == Some(ErrorCode::Unavailable)
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The server can't be reached right now (worth retrying later).
    pub fn is_offline(&self) -> bool {
        matches!(self, ClientError::Unreachable(_))
    }

    /// The server couldn't reach its directory ([`ClientError::DirectoryUnavailable`]).
    pub fn is_directory_unavailable(&self) -> bool {
        matches!(self, ClientError::DirectoryUnavailable)
    }

    pub fn is_signed_out(&self) -> bool {
        matches!(self, ClientError::SignedOut(_))
    }

    /// `retry_after` from a throttled or locked-out reply.
    pub fn retry_after(&self) -> Option<u64> {
        match self {
            ClientError::Api { error, .. } => error.retry_after,
            _ => None,
        }
    }
}

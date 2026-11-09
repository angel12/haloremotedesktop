use halo_server_api::{ApiError, ApiVersion, ErrorCode};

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

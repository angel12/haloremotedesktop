use std::io;

/// Why a VNC connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VncError {
    #[error("couldn't find the host")]
    Dns,
    #[error("connection refused")]
    Refused,
    #[error("timed out")]
    Timeout,
    #[error("network unreachable")]
    Unreachable,
    #[error("connection lost")]
    Lost,
    /// The server rejected the sign-in; its reason, if it gave one.
    #[error("sign-in failed: {0}")]
    AuthFailed(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("VNC protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for VncError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => VncError::Refused,
            io::ErrorKind::TimedOut => VncError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                VncError::Unreachable
            }
            _ => VncError::Lost,
        }
    }
}

impl From<crate::decode::DecodeError> for VncError {
    fn from(e: crate::decode::DecodeError) -> Self {
        VncError::Protocol(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, VncError::Refused),
            (io::ErrorKind::TimedOut, VncError::Timeout),
            (io::ErrorKind::NetworkUnreachable, VncError::Unreachable),
            (io::ErrorKind::HostUnreachable, VncError::Unreachable),
            (io::ErrorKind::UnexpectedEof, VncError::Lost),
            (io::ErrorKind::ConnectionReset, VncError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(VncError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }
}

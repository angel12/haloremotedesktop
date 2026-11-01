use std::io;

/// Why an RDP connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RdpError {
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
    /// The server refused the sign-in, with a message for the user when the
    /// reason is known.
    #[error("sign-in failed")]
    AuthFailed(Option<String>),
    /// Something this client or the server doesn't support; the text is for the user.
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("RDP protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for RdpError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => RdpError::Refused,
            io::ErrorKind::TimedOut => RdpError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                RdpError::Unreachable
            }
            _ => RdpError::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, RdpError::Refused),
            (io::ErrorKind::TimedOut, RdpError::Timeout),
            (io::ErrorKind::NetworkUnreachable, RdpError::Unreachable),
            (io::ErrorKind::HostUnreachable, RdpError::Unreachable),
            (io::ErrorKind::UnexpectedEof, RdpError::Lost),
            (io::ErrorKind::ConnectionReset, RdpError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(RdpError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }
}

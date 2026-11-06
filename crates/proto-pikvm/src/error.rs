use std::io;

/// Why a KVM call failed or a connection ended. Messages contain no secrets
/// or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PiKvmError {
    #[error("couldn't find the host")]
    Dns,
    #[error("connection refused")]
    Refused,
    #[error("network unreachable")]
    Unreachable,
    #[error("timed out")]
    Timeout,
    #[error("network error ({0})")]
    Io(io::ErrorKind),
    /// The server's certificate isn't the one accepted earlier.
    #[error("the server's certificate changed")]
    CertChanged,
    /// The user name or password was refused (401 or 403 at login).
    #[error("the user name or password was refused")]
    BadCredentials,
    /// The KVM offers no H.264 video (a JPEG-only PiKVM).
    #[error("This KVM doesn't offer H.264 video.")]
    NoH264,
    /// A reply Halo can't use: the endpoint and what was wrong.
    #[error("KVM protocol error: {0}")]
    Protocol(String),
    /// An HTTP status Halo doesn't expect.
    #[error("the KVM answered {endpoint} with HTTP {status}")]
    Http { endpoint: &'static str, status: u16 },
    /// The WebSocket closed.
    #[error("connection closed")]
    Closed,
}

impl From<io::Error> for PiKvmError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => PiKvmError::Refused,
            io::ErrorKind::TimedOut => PiKvmError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                PiKvmError::Unreachable
            }
            kind => PiKvmError::Io(kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, PiKvmError::Refused),
            (io::ErrorKind::TimedOut, PiKvmError::Timeout),
            (io::ErrorKind::NetworkUnreachable, PiKvmError::Unreachable),
            (io::ErrorKind::HostUnreachable, PiKvmError::Unreachable),
            (
                io::ErrorKind::UnexpectedEof,
                PiKvmError::Io(io::ErrorKind::UnexpectedEof),
            ),
            (
                io::ErrorKind::ConnectionReset,
                PiKvmError::Io(io::ErrorKind::ConnectionReset),
            ),
        ];
        for (kind, expected) in cases {
            assert_eq!(
                PiKvmError::from(io::Error::from(kind)),
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn messages_are_for_the_user() {
        assert_eq!(
            PiKvmError::NoH264.to_string(),
            "This KVM doesn't offer H.264 video."
        );
        assert_eq!(
            PiKvmError::Http {
                endpoint: "/api/auth/login",
                status: 500
            }
            .to_string(),
            "the KVM answered /api/auth/login with HTTP 500"
        );
    }
}

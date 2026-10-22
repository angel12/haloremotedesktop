use std::io;

/// Why an SSH connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SshError {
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
    #[error("the host key wasn't trusted")]
    HostKeyRejected,
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("SSH protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for SshError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => SshError::Refused,
            io::ErrorKind::TimedOut => SshError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                SshError::Unreachable
            }
            _ => SshError::Lost,
        }
    }
}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        use russh::Error as E;
        match e {
            E::UnknownKey => SshError::HostKeyRejected,
            E::NoCommonAlgo { .. } => SshError::Unsupported(e.to_string()),
            E::IO(io) => io.into(),
            E::KeepaliveTimeout
            | E::InactivityTimeout
            | E::ConnectionTimeout
            | E::HUP
            | E::Disconnect
            | E::SendError
            | E::RecvError => SshError::Lost,
            other => SshError::Protocol(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, SshError::Refused),
            (io::ErrorKind::TimedOut, SshError::Timeout),
            (io::ErrorKind::NetworkUnreachable, SshError::Unreachable),
            (io::ErrorKind::HostUnreachable, SshError::Unreachable),
            (io::ErrorKind::UnexpectedEof, SshError::Lost),
            (io::ErrorKind::ConnectionReset, SshError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(SshError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }

    #[test]
    fn russh_errors_are_classified() {
        assert_eq!(
            SshError::from(russh::Error::UnknownKey),
            SshError::HostKeyRejected
        );
        assert_eq!(
            SshError::from(russh::Error::KeepaliveTimeout),
            SshError::Lost
        );
        assert_eq!(SshError::from(russh::Error::Disconnect), SshError::Lost);
        assert!(matches!(
            SshError::from(russh::Error::Inconsistent),
            SshError::Protocol(_)
        ));
    }
}

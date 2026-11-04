use std::io;

/// How far a message from Proxmox is shown (characters).
const MESSAGE_LIMIT: usize = 200;

/// Why a Proxmox call failed or the console ended. Messages contain no secrets
/// or addresses; the `String`s are Proxmox's own words for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProxmoxError {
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
    /// The server presented a different certificate than the one accepted.
    #[error("the server's certificate changed")]
    CertChanged,
    /// Proxmox rejected the API token (HTTP 401).
    #[error("the API token was rejected")]
    Unauthorized,
    /// The token is valid but lacks a privilege (HTTP 403).
    #[error("not allowed: {0}")]
    Forbidden(String),
    #[error("no such guest")]
    NoSuchGuest,
    /// The console answer has no VNC password: a Proxmox release older than
    /// the one this client needs.
    #[error("this Proxmox version is too old")]
    TooOld,
    #[error("Proxmox reported an error: {0}")]
    Server(String),
    #[error("Proxmox protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for ProxmoxError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => ProxmoxError::Refused,
            io::ErrorKind::TimedOut => ProxmoxError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                ProxmoxError::Unreachable
            }
            _ => ProxmoxError::Lost,
        }
    }
}

impl ProxmoxError {
    /// Maps a failed HTTP reply: 401 is a rejected token, 403 a missing
    /// privilege, 404 (or a "does not exist" message) a missing guest or node,
    /// anything else Proxmox's own message.
    pub fn from_http(status: u16, body: &[u8]) -> Self {
        let message = message_from_body(body);
        let lower = message.as_deref().unwrap_or("").to_lowercase();
        match status {
            401 => ProxmoxError::Unauthorized,
            403 => ProxmoxError::Forbidden(message.unwrap_or_else(|| "forbidden".into())),
            404 => ProxmoxError::NoSuchGuest,
            _ if lower.contains("does not exist") || lower.contains("no such") => {
                ProxmoxError::NoSuchGuest
            }
            _ => ProxmoxError::Server(message.unwrap_or_else(|| format!("HTTP {status}"))),
        }
    }
}

/// The text Proxmox gave for an error: its `message`, or its `errors` map
/// flattened to `field: reason` pairs, cut to 200 characters. `None` when the
/// body is not JSON or says nothing.
pub fn message_from_body(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let mut text = value
        .get("message")
        .and_then(|m| m.as_str())
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    if let Some(errors) = value.get("errors").and_then(|e| e.as_object()) {
        let flat = errors
            .iter()
            .map(|(field, reason)| match reason.as_str() {
                Some(reason) => format!("{field}: {}", reason.trim()),
                None => format!("{field}: {reason}"),
            })
            .collect::<Vec<_>>()
            .join("; ");
        if !flat.is_empty() {
            // The map is the detail; the message above it is often just "Parameter verification failed."
            text = Some(match text {
                Some(message) => format!("{message} {flat}"),
                None => flat,
            });
        }
    }
    text.map(|t| {
        t.chars()
            .take(MESSAGE_LIMIT)
            .collect::<String>()
            .trim_end()
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, ProxmoxError::Refused),
            (io::ErrorKind::TimedOut, ProxmoxError::Timeout),
            (io::ErrorKind::NetworkUnreachable, ProxmoxError::Unreachable),
            (io::ErrorKind::HostUnreachable, ProxmoxError::Unreachable),
            (io::ErrorKind::UnexpectedEof, ProxmoxError::Lost),
            (io::ErrorKind::ConnectionReset, ProxmoxError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(
                ProxmoxError::from(io::Error::from(kind)),
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_message_comes_from_the_message_field() {
        let body =
            br#"{"data":null,"message":"Permission check failed (/vms/100, VM.PowerMgmt)\n"}"#;
        assert_eq!(
            message_from_body(body).as_deref(),
            Some("Permission check failed (/vms/100, VM.PowerMgmt)")
        );
    }

    #[test]
    fn an_errors_map_is_flattened() {
        let body = br#"{"data":null,"errors":{"vmid":"value '1' does not have a value in the enumeration","width":"value does not match the required pattern"}}"#;
        let message = message_from_body(body).unwrap();
        assert!(
            message.contains("vmid: value '1' does not have"),
            "{message}"
        );
        assert!(
            message.contains("; width: value does not match"),
            "{message}"
        );
    }

    #[test]
    fn the_message_and_the_errors_are_joined() {
        let body = br#"{"data":null,"errors":{"width":"property is not defined in schema"},"message":"Parameter verification failed."}"#;
        assert_eq!(
            message_from_body(body).as_deref(),
            Some("Parameter verification failed. width: property is not defined in schema")
        );
    }

    #[test]
    fn a_long_message_is_cut_to_200_characters() {
        let body = format!(r#"{{"message":"{}"}}"#, "é".repeat(500));
        assert_eq!(
            message_from_body(body.as_bytes()).unwrap().chars().count(),
            200
        );
    }

    #[test]
    fn a_body_without_a_message_gives_none() {
        assert_eq!(message_from_body(b"<html>502</html>"), None);
        assert_eq!(message_from_body(br#"{"data":null}"#), None);
        assert_eq!(message_from_body(br#"{"message":"  "}"#), None);
    }

    #[test]
    fn http_statuses_map_to_errors() {
        assert_eq!(
            ProxmoxError::from_http(401, b""),
            ProxmoxError::Unauthorized
        );
        assert_eq!(
            ProxmoxError::from_http(
                403,
                br#"{"data":null,"message":"Permission check failed (/vms/100, VM.PowerMgmt)"}"#
            ),
            ProxmoxError::Forbidden("Permission check failed (/vms/100, VM.PowerMgmt)".into())
        );
        assert_eq!(ProxmoxError::from_http(404, b""), ProxmoxError::NoSuchGuest);
        assert_eq!(
            ProxmoxError::from_http(
                500,
                br#"{"data":null,"message":"Configuration file 'nodes/pve1/qemu-server/999.conf' does not exist"}"#
            ),
            ProxmoxError::NoSuchGuest
        );
        assert_eq!(
            ProxmoxError::from_http(500, br#"{"data":null,"message":"can't lock file"}"#),
            ProxmoxError::Server("can't lock file".into())
        );
        assert_eq!(
            ProxmoxError::from_http(503, b"busy"),
            ProxmoxError::Server("HTTP 503".into())
        );
    }
}

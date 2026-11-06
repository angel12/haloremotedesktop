use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::protocol::Protocol;

/// A server host key the user has trusted, keyed by `(host, port)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHost {
    pub id: Uuid,
    /// Normalized with [`KnownHost::normalize_host`].
    pub host: String,
    pub port: u16,
    /// SSH algorithm name, e.g. `ssh-ed25519`.
    pub key_type: String,
    /// `SHA256:<base64>`, as `ssh-keygen -l` prints it.
    pub fingerprint: String,
    pub added_at_ms: i64,
}

impl KnownHost {
    pub fn new(
        host: &str,
        port: u16,
        key_type: impl Into<String>,
        fingerprint: impl Into<String>,
        added_at_ms: i64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            host: Self::normalize_host(host),
            port,
            key_type: key_type.into(),
            fingerprint: fingerprint.into(),
            added_at_ms,
        }
    }

    /// Trims whitespace and a DNS trailing dot, lower-cases, and unbrackets IPv6.
    pub fn normalize_host(host: &str) -> String {
        let h = host.trim();
        let h = h
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(h);
        h.trim_end_matches('.').to_ascii_lowercase()
    }

    pub fn matches(&self, host: &str, port: u16) -> bool {
        self.port == port && Self::normalize_host(&self.host) == Self::normalize_host(host)
    }
}

/// What an [`InsecureAck`] acknowledges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsecureKind {
    /// The session isn't encrypted (RFB after sign-in).
    Unencrypted,
    /// The VNC server asks for no password at all.
    NoPassword,
}

/// The user accepted connecting to `(host, port)` despite `kind`. Asked once per
/// server, like a trusted host key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsecureAck {
    pub id: Uuid,
    /// Normalized with [`KnownHost::normalize_host`].
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
    pub kind: InsecureKind,
    pub added_at_ms: i64,
}

impl InsecureAck {
    pub fn new(
        host: &str,
        port: u16,
        protocol: Protocol,
        kind: InsecureKind,
        added_at_ms: i64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            host: KnownHost::normalize_host(host),
            port,
            protocol,
            kind,
            added_at_ms,
        }
    }

    pub fn matches(&self, host: &str, port: u16, kind: InsecureKind) -> bool {
        self.port == port
            && self.kind == kind
            && KnownHost::normalize_host(&self.host) == KnownHost::normalize_host(host)
    }
}

/// A server's TLS certificate the user has trusted, keyed by `(host, port, protocol)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedCert {
    pub id: Uuid,
    /// Normalized with [`KnownHost::normalize_host`].
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
    /// SHA-256 of the leaf certificate's DER, as uppercase hex pairs joined by colons.
    pub sha256: String,
    /// The certificate's subject, for the "changed" prompt.
    pub subject: String,
    /// When the certificate expires, in Unix milliseconds.
    pub not_after_ms: i64,
    pub added_at_ms: i64,
}

impl PinnedCert {
    pub fn new(
        host: &str,
        port: u16,
        protocol: Protocol,
        sha256: impl Into<String>,
        subject: impl Into<String>,
        not_after_ms: i64,
        added_at_ms: i64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            host: KnownHost::normalize_host(host),
            port,
            protocol,
            sha256: sha256.into(),
            subject: subject.into(),
            not_after_ms,
            added_at_ms,
        }
    }

    pub fn matches(&self, host: &str, port: u16, protocol: Protocol) -> bool {
        self.protocol == protocol
            && self.port == port
            && KnownHost::normalize_host(&self.host) == KnownHost::normalize_host(host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_host_names() {
        assert_eq!(
            KnownHost::normalize_host("  DB01.Example.COM "),
            "db01.example.com"
        );
        assert_eq!(KnownHost::normalize_host("[FE80::1]"), "fe80::1");
        assert_eq!(KnownHost::normalize_host("10.0.0.5"), "10.0.0.5");
    }

    #[test]
    fn matches_on_normalized_host_and_port() {
        let k = KnownHost::new("DB01", 22, "ssh-ed25519", "SHA256:abc", 1);
        assert_eq!(k.host, "db01");
        assert!(k.matches("db01", 22));
        assert!(k.matches(" Db01 ", 22));
        assert!(!k.matches("db01", 2222));
        assert!(!k.matches("db02", 22));
    }

    #[test]
    fn roundtrips_through_json() {
        let k = KnownHost::new("h", 22, "ssh-ed25519", "SHA256:abc", 7);
        let json = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<KnownHost>(&json).unwrap(), k);
    }

    #[test]
    fn insecure_acks_match_on_host_port_and_kind() {
        let a = InsecureAck::new(
            " Mac-Mini ",
            5900,
            Protocol::ScreenSharing,
            InsecureKind::Unencrypted,
            1,
        );
        assert_eq!(a.host, "mac-mini");
        assert!(a.matches("mac-mini", 5900, InsecureKind::Unencrypted));
        assert!(!a.matches("mac-mini", 5900, InsecureKind::NoPassword));
        assert!(!a.matches("mac-mini", 5901, InsecureKind::Unencrypted));
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains("\"kind\":\"unencrypted\""), "{json}");
        assert_eq!(serde_json::from_str::<InsecureAck>(&json).unwrap(), a);
    }

    #[test]
    fn pinned_certs_match_on_normalized_host_and_port() {
        let c = PinnedCert::new(" PC01 ", 3389, Protocol::Rdp, "AB:CD", "CN=pc01", 9, 1);
        assert_eq!(c.host, "pc01");
        assert!(c.matches("pc01", 3389, Protocol::Rdp));
        assert!(!c.matches("pc01", 3390, Protocol::Rdp));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<PinnedCert>(&json).unwrap(), c);
    }
}

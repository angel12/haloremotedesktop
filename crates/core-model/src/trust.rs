use serde::{Deserialize, Serialize};
use uuid::Uuid;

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

    /// Trims, lower-cases, and drops the brackets around an IPv6 literal.
    pub fn normalize_host(host: &str) -> String {
        let h = host.trim();
        let h = h
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(h);
        h.to_ascii_lowercase()
    }

    pub fn matches(&self, host: &str, port: u16) -> bool {
        self.port == port && self.host == Self::normalize_host(host)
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
}

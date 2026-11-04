use std::fmt;

use zeroize::Zeroizing;

/// A Proxmox API token: its id (`user@realm!name`) and secret. The secret is
/// wiped on drop and never shown by `Debug`.
#[derive(Clone)]
pub struct ApiToken {
    pub id: String,
    pub secret: Zeroizing<String>,
}

impl ApiToken {
    pub fn new(id: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            secret: Zeroizing::new(secret.into()),
        }
    }

    /// The `Authorization` header value: `PVEAPIToken=<id>=<secret>`.
    pub fn header_value(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("PVEAPIToken={}={}", self.id, self.secret.as_str()))
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiToken")
            .field("id", &self.id)
            .field("secret", &"<hidden>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_joins_id_and_secret() {
        let token = ApiToken::new("halo@pve!test", "halo-test-secret");
        assert_eq!(
            token.header_value().as_str(),
            "PVEAPIToken=halo@pve!test=halo-test-secret"
        );
    }

    #[test]
    fn debug_hides_the_secret() {
        let token = ApiToken::new("halo@pve!test", "halo-test-secret");
        let shown = format!("{token:?}");
        assert!(shown.contains("halo@pve!test"));
        assert!(!shown.contains("halo-test-secret"));
    }
}

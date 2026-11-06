use std::fmt;

use zeroize::Zeroizing;

/// The `auth_token` cookie kvmd hands out at sign-in. It is wiped on drop and
/// never shown by `Debug`.
#[derive(Clone)]
pub struct AuthToken(Zeroizing<String>);

impl AuthToken {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthToken(***)")
    }
}

/// The token in a `Set-Cookie` header value: `auth_token=<value>`, up to the
/// first `;`. `None` when the cookie is another one or its value is empty.
pub fn from_set_cookie(header: &str) -> Option<AuthToken> {
    let value = header.trim().strip_prefix("auth_token=")?;
    let value = value.split(';').next().unwrap_or("").trim();
    (!value.is_empty()).then(|| AuthToken::new(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value() {
        let token = AuthToken::new("0123abcd");
        let shown = format!("{token:?}");
        assert_eq!(shown, "AuthToken(***)");
        assert!(!shown.contains("0123abcd"));
        assert_eq!(token.as_str(), "0123abcd");
    }

    #[test]
    fn the_token_is_read_from_a_set_cookie_header() {
        let token =
            from_set_cookie("auth_token=abc123def; Path=/; HttpOnly; SameSite=Strict").unwrap();
        assert_eq!(token.as_str(), "abc123def");
        assert_eq!(from_set_cookie("auth_token=xyz").unwrap().as_str(), "xyz");
        assert_eq!(
            from_set_cookie("  auth_token=xyz ; Path=/")
                .unwrap()
                .as_str(),
            "xyz"
        );
    }

    #[test]
    fn an_empty_or_other_cookie_gives_none() {
        assert!(from_set_cookie("auth_token=").is_none());
        assert!(from_set_cookie("auth_token=; Path=/").is_none());
        assert!(from_set_cookie("session=abc; Path=/").is_none());
        assert!(from_set_cookie("").is_none());
    }
}

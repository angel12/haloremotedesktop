//! Opaque bearer tokens (refresh, access, invite, setup, admin session): 32
//! random bytes as unpadded base64url. Only the SHA-256 hash is stored.

use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

pub const TOKEN_BYTES: usize = 32;

/// Invite links last 7 days.
pub const INVITE_TTL_SECS: i64 = 7 * 24 * 3600;

/// An invite (or setup token) works once, before it expires.
pub fn invite_is_usable(expires_at: i64, used_at: Option<i64>, now: i64) -> bool {
    used_at.is_none() && now < expires_at
}

/// SHA-256 of a token's text, the only form the server stores.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash(pub [u8; 32]);

impl TokenHash {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// From a stored BLOB; `None` unless exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        <[u8; 32]>::try_from(bytes).ok().map(TokenHash)
    }
}

impl fmt::Debug for TokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenHash(..)")
    }
}

/// A freshly issued token: give `token` to the client, store `hash`.
#[derive(Clone)]
pub struct NewToken {
    pub token: String,
    pub hash: TokenHash,
}

impl fmt::Debug for NewToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewToken(<redacted>)")
    }
}

pub fn new_token() -> NewToken {
    let mut bytes = [0u8; TOKEN_BYTES];
    OsRng.fill_bytes(&mut bytes);
    let token = BASE64URL_NOPAD.encode(&bytes);
    let hash = hash_token(&token);
    NewToken { token, hash }
}

/// Hashes whatever text the client presented; unknown text just finds no row.
pub fn hash_token(token: &str) -> TokenHash {
    TokenHash(Sha256::digest(token.as_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_32_random_bytes_in_base64url() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.token.len(), 43);
        assert_eq!(
            BASE64URL_NOPAD.decode(a.token.as_bytes()).unwrap().len(),
            32
        );
        assert_ne!(a.token, b.token);
        assert_eq!(hash_token(&a.token), a.hash);
        assert_ne!(a.hash, b.hash);
    }

    #[test]
    fn hash_is_sha256_of_the_text() {
        // SHA-256("abc").
        assert_eq!(
            data_encoding::HEXLOWER.encode(hash_token("abc").as_bytes()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(TokenHash::from_slice(&[0; 31]).is_none());
        assert_eq!(
            TokenHash::from_slice(hash_token("abc").as_bytes()),
            Some(hash_token("abc"))
        );
    }

    #[test]
    fn invites_expire_and_work_once() {
        let issued = 1_000;
        let expires = issued + INVITE_TTL_SECS;
        assert!(invite_is_usable(expires, None, issued));
        assert!(invite_is_usable(expires, None, expires - 1));
        assert!(!invite_is_usable(expires, None, expires));
        assert!(!invite_is_usable(expires, Some(issued + 5), issued + 6));
    }

    #[test]
    fn debug_never_shows_the_token() {
        let t = new_token();
        assert!(!format!("{t:?}").contains(&t.token));
    }
}

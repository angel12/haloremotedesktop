//! One-time messages for the page after a form POST (post/redirect/get).
//!
//! An admin action stores what happened (a notice, an error, a new invite
//! link, or the values typed into a rejected form) against the admin
//! session, then redirects; the next page shown to that session takes it.
//! A refresh therefore never repeats an action, and an invite link is shown
//! once. Flashes live in memory only (invite links embed a token, and
//! tokens are stored hashed), and are dropped after [`FLASH_TTL_SECS`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use halo_server_auth::TokenHash;

use super::users::LinkView;

/// An unread flash is dropped after five minutes.
pub const FLASH_TTL_SECS: i64 = 300;

/// What the next page shows once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Flash {
    pub notice: Option<String>,
    pub error: Option<String>,
    /// A new invite link to show with a copy button.
    pub link: Option<LinkView>,
    /// Field values of a rejected form, to fill it in again.
    pub form: Vec<(String, String)>,
}

impl Flash {
    pub fn notice(text: impl Into<String>) -> Flash {
        Flash {
            notice: Some(text.into()),
            ..Flash::default()
        }
    }

    pub fn error(text: impl Into<String>) -> Flash {
        Flash {
            error: Some(text.into()),
            ..Flash::default()
        }
    }

    /// A typed field value, if the flash carries the form.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.form
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// The flashes of all admin sessions, keyed by session-token hash. Cheap to
/// clone; one per [`super::router`].
#[derive(Clone, Default)]
pub struct Flashes(Arc<Mutex<HashMap<TokenHash, (i64, Flash)>>>);

impl Flashes {
    fn lock(&self) -> MutexGuard<'_, HashMap<TokenHash, (i64, Flash)>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Stores `flash` for the session (replacing any unread one) and drops
    /// stale ones.
    pub(crate) fn put(&self, session: TokenHash, flash: Flash, now: i64) {
        let mut map = self.lock();
        map.retain(|_, (at, _)| now - *at < FLASH_TTL_SECS);
        map.insert(session, (now, flash));
    }

    /// Takes the session's flash, if any and still fresh.
    pub(crate) fn take(&self, session: &TokenHash, now: i64) -> Option<Flash> {
        let (at, flash) = self.lock().remove(session)?;
        (now - at < FLASH_TTL_SECS).then_some(flash)
    }

    /// Forgets the session's flash (at sign-out).
    pub(crate) fn forget(&self, session: &TokenHash) {
        self.lock().remove(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_server_auth::hash_token;

    #[test]
    fn flashes_are_taken_once_and_expire() {
        let flashes = Flashes::default();
        let (a, b) = (hash_token("a"), hash_token("b"));
        flashes.put(a, Flash::notice("Saved."), 100);
        assert_eq!(flashes.take(&b, 100), None);
        assert_eq!(flashes.take(&a, 101), Some(Flash::notice("Saved.")));
        assert_eq!(flashes.take(&a, 102), None, "only once");
        flashes.put(a, Flash::error("No."), 100);
        assert_eq!(flashes.take(&a, 100 + FLASH_TTL_SECS), None, "stale");
        flashes.put(b, Flash::notice("x"), 100);
        flashes.forget(&b);
        assert_eq!(flashes.take(&b, 100), None);
        let typed = Flash {
            form: vec![("ttl".into(), "4".into())],
            ..Flash::default()
        };
        assert_eq!(typed.field("ttl"), Some("4"));
        assert_eq!(typed.field("other"), None);
    }
}

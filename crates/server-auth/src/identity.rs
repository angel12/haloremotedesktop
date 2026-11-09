use crate::{verify_totp, PasswordHasher};

/// What the server stores for a local account. `None` fields mean "not set
/// yet" (an invited user who hasn't finished, or a re-issued invite).
#[derive(Clone, Copy)]
pub struct StoredCredentials<'a> {
    pub password_hash: Option<&'a str>,
    pub totp_secret: Option<&'a [u8]>,
    /// The TOTP step of the last accepted code; a code must be newer.
    pub totp_last_step: Option<u64>,
}

/// The outcome of a password + TOTP check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Both factors are right. The caller records `totp_step` as the
    /// account's last accepted step (only if it is still newer than the
    /// stored one, so two requests can't both use one code).
    Ok { totp_step: u64 },
    /// Unknown user, no password set yet, or a wrong password.
    WrongPassword,
    /// The password was right, the TOTP code wasn't (or was already used).
    WrongTotp,
}

/// Where accounts are verified. Slice 2 has only [`Local`]; LDAP arrives in
/// slice 4 behind the same trait.
pub trait IdentitySource: Send + Sync {
    /// Short name for logs and the admin UI, e.g. `"local"`.
    fn name(&self) -> &'static str;

    /// Checks a sign-in. `stored` is `None` for an unknown username; the
    /// implementation still spends the time of a real check.
    fn verify(
        &self,
        stored: Option<StoredCredentials<'_>>,
        password: &str,
        totp: &str,
        now_unix: i64,
    ) -> Verdict;
}

/// Local accounts: argon2id password and a TOTP secret, both required.
#[derive(Debug, Clone)]
pub struct Local {
    hasher: PasswordHasher,
}

impl Local {
    pub fn new(hasher: PasswordHasher) -> Self {
        Local { hasher }
    }

    pub fn hasher(&self) -> &PasswordHasher {
        &self.hasher
    }
}

impl IdentitySource for Local {
    fn name(&self) -> &'static str {
        "local"
    }

    fn verify(
        &self,
        stored: Option<StoredCredentials<'_>>,
        password: &str,
        totp: &str,
        now_unix: i64,
    ) -> Verdict {
        let Some(StoredCredentials {
            password_hash: Some(hash),
            totp_secret,
            totp_last_step,
        }) = stored
        else {
            self.hasher.verify_dummy(password);
            return Verdict::WrongPassword;
        };
        if !self.hasher.verify(password, hash) {
            return Verdict::WrongPassword;
        }
        let now = u64::try_from(now_unix).unwrap_or(0);
        // A password without TOTP can't happen through the invite flow;
        // refuse rather than let it sign in with one factor.
        let step = totp_secret.and_then(|secret| verify_totp(secret, totp, now));
        match step {
            Some(step) if totp_last_step.is_none_or(|last| step > last) => {
                Verdict::Ok { totp_step: step }
            }
            _ => Verdict::WrongTotp,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{totp_at, PasswordParams, TotpSecret};

    fn local() -> Local {
        Local::new(PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap())
    }

    #[test]
    fn local_needs_both_factors() {
        let local = local();
        assert_eq!(local.name(), "local");
        let hash = local.hasher().hash("password-1").unwrap();
        let secret = TotpSecret::generate();
        let now = 1_700_000_000i64;
        let code = format!("{:06}", totp_at(secret.as_bytes(), now as u64));
        let stored = StoredCredentials {
            password_hash: Some(&hash),
            totp_secret: Some(secret.as_bytes()),
            totp_last_step: None,
        };
        let step = now as u64 / 30;
        assert_eq!(
            local.verify(Some(stored), "password-1", &code, now),
            Verdict::Ok { totp_step: step }
        );
        assert_eq!(
            local.verify(Some(stored), "password-2", &code, now),
            Verdict::WrongPassword
        );
        let wrong = format!(
            "{:06}",
            (totp_at(secret.as_bytes(), now as u64) + 1) % 1_000_000
        );
        assert_eq!(
            local.verify(Some(stored), "password-1", &wrong, now),
            Verdict::WrongTotp
        );
        assert_eq!(
            local.verify(Some(stored), "password-1", &code, now + 120),
            Verdict::WrongTotp
        );
    }

    #[test]
    fn a_code_works_once() {
        let local = local();
        let hash = local.hasher().hash("password-1").unwrap();
        let secret = TotpSecret::generate();
        let now = 1_700_000_000i64;
        let step = now as u64 / 30;
        let code = |t: i64| format!("{:06}", totp_at(secret.as_bytes(), t as u64));
        let after = |last: u64| StoredCredentials {
            password_hash: Some(&hash),
            totp_secret: Some(secret.as_bytes()),
            totp_last_step: Some(last),
        };
        // The code of the step already used, or an older one, is refused.
        assert_eq!(
            local.verify(Some(after(step)), "password-1", &code(now), now),
            Verdict::WrongTotp
        );
        assert_eq!(
            local.verify(Some(after(step)), "password-1", &code(now - 30), now),
            Verdict::WrongTotp
        );
        // The next step's code (still inside the window) is accepted.
        assert_eq!(
            local.verify(Some(after(step)), "password-1", &code(now + 30), now),
            Verdict::Ok {
                totp_step: step + 1
            }
        );
    }

    #[test]
    fn unknown_or_unfinished_accounts_fail_as_wrong_password() {
        let local = local();
        assert_eq!(local.verify(None, "x", "000000", 0), Verdict::WrongPassword);
        let unfinished = StoredCredentials {
            password_hash: None,
            totp_secret: None,
            totp_last_step: None,
        };
        assert_eq!(
            local.verify(Some(unfinished), "x", "000000", 0),
            Verdict::WrongPassword
        );
        let hash = local.hasher().hash("password-1").unwrap();
        let no_totp = StoredCredentials {
            password_hash: Some(&hash),
            totp_secret: None,
            totp_last_step: None,
        };
        assert_eq!(
            local.verify(Some(no_totp), "password-1", "000000", 0),
            Verdict::WrongTotp
        );
    }

    #[test]
    fn identity_source_is_object_safe() {
        let source: Box<dyn IdentitySource> = Box::new(local());
        assert_eq!(source.name(), "local");
    }
}

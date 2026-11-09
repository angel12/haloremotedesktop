use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;

use crate::AuthError;

pub const MIN_PASSWORD_LEN: usize = 8;
pub const MAX_PASSWORD_LEN: usize = 1024;

/// Refuses passwords shorter than [`MIN_PASSWORD_LEN`] characters or longer
/// than [`MAX_PASSWORD_LEN`] bytes.
pub fn check_password_strength(password: &str) -> Result<(), AuthError> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AuthError::WeakPassword {
            min: MIN_PASSWORD_LEN,
        });
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err(AuthError::PasswordTooLong);
    }
    Ok(())
}

/// argon2id cost for new hashes. Verification always uses the parameters
/// stored in the hash itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl PasswordParams {
    /// OWASP's argon2id baseline: 19 MiB, 2 passes, 1 lane.
    pub const DEFAULT: PasswordParams = PasswordParams {
        m_cost_kib: 19 * 1024,
        t_cost: 2,
        p_cost: 1,
    };

    /// Cheap parameters so API tests can sign in many times.
    #[cfg(any(test, feature = "test-support"))]
    pub const INSECURE_FOR_TESTS: PasswordParams = PasswordParams {
        m_cost_kib: 64,
        t_cost: 1,
        p_cost: 1,
    };
}

impl Default for PasswordParams {
    fn default() -> Self {
        PasswordParams::DEFAULT
    }
}

/// Hashes and verifies passwords as argon2id PHC strings.
#[derive(Debug, Clone)]
pub struct PasswordHasher {
    params: PasswordParams,
    /// Verified against when the user doesn't exist, so timing doesn't tell.
    dummy: String,
}

impl PasswordHasher {
    pub fn new(params: PasswordParams) -> Result<Self, AuthError> {
        let mut hasher = PasswordHasher {
            params,
            dummy: String::new(),
        };
        hasher.dummy = hasher.hash("halo-dummy-password")?;
        Ok(hasher)
    }

    pub fn params(&self) -> PasswordParams {
        self.params
    }

    fn argon(&self) -> Result<Argon2<'static>, AuthError> {
        let params = Params::new(
            self.params.m_cost_kib,
            self.params.t_cost,
            self.params.p_cost,
            None,
        )
        .map_err(|e| AuthError::Hash(e.to_string()))?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
    }

    /// A PHC string (`$argon2id$v=19$m=…`) with a fresh random salt.
    pub fn hash(&self, password: &str) -> Result<String, AuthError> {
        if password.len() > MAX_PASSWORD_LEN {
            return Err(AuthError::PasswordTooLong);
        }
        let salt = SaltString::generate(&mut OsRng);
        self.argon()?
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| AuthError::Hash(e.to_string()))
    }

    /// False for a wrong password and for a malformed hash.
    pub fn verify(&self, password: &str, phc: &str) -> bool {
        if password.len() > MAX_PASSWORD_LEN {
            return false;
        }
        let Ok(parsed) = PasswordHash::new(phc) else {
            return false;
        };
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    }

    /// Spends the same time as [`verify`](Self::verify) and always fails.
    pub fn verify_dummy(&self, password: &str) -> bool {
        let _ = self.verify(password, &self.dummy);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hasher() -> PasswordHasher {
        PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap()
    }

    #[test]
    fn hashes_are_argon2id_salted_and_verify() {
        let h = hasher();
        let a = h.hash("correct horse").unwrap();
        let b = h.hash("correct horse").unwrap();
        assert!(a.starts_with("$argon2id$v=19$m=64,t=1,p=1$"));
        assert_ne!(a, b, "fresh salt per hash");
        assert!(h.verify("correct horse", &a));
        assert!(!h.verify("correct horsf", &a));
        assert!(!h.verify("correct horse", "not a phc string"));
    }

    #[test]
    fn verify_uses_the_parameters_in_the_hash() {
        let cheap = hasher().hash("pw-123456").unwrap();
        let default = PasswordHasher {
            params: PasswordParams::DEFAULT,
            dummy: String::new(),
        };
        assert!(default.verify("pw-123456", &cheap));
    }

    #[test]
    fn dummy_verify_always_fails() {
        let h = hasher();
        assert!(!h.verify_dummy("halo-dummy-password"));
    }

    #[test]
    fn strength_rules() {
        assert_eq!(
            check_password_strength("short"),
            Err(AuthError::WeakPassword { min: 8 })
        );
        assert_eq!(
            check_password_strength("ééééééé"),
            Err(AuthError::WeakPassword { min: 8 })
        );
        assert!(check_password_strength("long enough").is_ok());
        let huge = "x".repeat(MAX_PASSWORD_LEN + 1);
        assert_eq!(
            check_password_strength(&huge),
            Err(AuthError::PasswordTooLong)
        );
        assert_eq!(hasher().hash(&huge), Err(AuthError::PasswordTooLong));
        assert!(!hasher().verify(&huge, "$argon2id$"));
    }
}

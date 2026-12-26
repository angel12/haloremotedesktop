//! Vault keys between unlocks, in the system keyring: Secret Service (GNOME Keyring,
//! KWallet) on Linux, Credential Manager on Windows. The Apple app keeps the same items
//! in the Keychain, under the same service and account names.
//!
//! Unlike the Keychain items, which sit behind Face ID or Touch ID, these open with the
//! login session, so the app only uses them when the "Remember vault keys" setting is on.

use zeroize::Zeroizing;

const SERVICE: &str = "com.spencermcguire.halord.vault";

fn account(vault_id: &str) -> String {
    format!("vault-key.{vault_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStore {
    /// The platform's keyring.
    System,
    /// Keys aren't remembered: saving does nothing and nothing is found.
    Off,
}

impl KeyStore {
    /// False when `HALO_NO_KEYRING` is set: the keyring is never touched.
    pub fn available() -> bool {
        std::env::var_os("HALO_NO_KEYRING").is_none()
    }

    /// Saves a vault's key.
    pub fn save(self, vault_id: &str, key: &[u8]) -> Result<(), String> {
        self.save_item(&account(vault_id), key)
    }

    /// A vault's saved key, or `None` when there isn't one.
    pub fn load(self, vault_id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        self.load_item(&account(vault_id))
    }

    /// Forgets a vault's key; a key that isn't there is not an error.
    pub fn delete(vault_id: &str) -> Result<(), String> {
        Self::delete_item(&account(vault_id))
    }

    /// Saves `secret` under the keyring account `name` (see [`server_refresh`]
    /// and [`server_key`] for the others the app keeps).
    pub fn save_item(self, name: &str, secret: &[u8]) -> Result<(), String> {
        match self {
            Self::Off => Ok(()),
            Self::System => keyring::Entry::new(SERVICE, name)
                .and_then(|entry| entry.set_secret(secret))
                .map_err(|e| e.to_string()),
        }
    }

    pub fn load_item(self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        match self {
            Self::Off => Ok(None),
            Self::System => {
                match keyring::Entry::new(SERVICE, name).and_then(|entry| entry.get_secret()) {
                    Ok(secret) => Ok(Some(Zeroizing::new(secret))),
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(e) => Err(e.to_string()),
                }
            }
        }
    }

    pub fn delete_item(name: &str) -> Result<(), String> {
        if !Self::available() {
            return Ok(());
        }
        match keyring::Entry::new(SERVICE, name).and_then(|entry| entry.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// A server account's refresh token: kept whenever the keyring is there, so
/// the device stays signed in (it decrypts nothing).
pub fn server_refresh(account_id: &str) -> String {
    format!("server-refresh.{account_id}")
}

/// A server account's private key (64 bytes), which opens its vaults: kept only
/// while "Remember vault keys" is on, like a vault key.
pub fn server_key(account_id: &str) -> String {
    format!("server-key.{account_id}")
}

/// Refresh tokens keep sync signed in independently of remembered decryption keys.
pub fn forget_keys(
    vaults: Vec<String>,
    accounts: Vec<String>,
    mut delete: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let items = vaults
        .iter()
        .map(|id| account(id))
        .chain(accounts.iter().map(|id| server_key(id)));
    let mut errors = Vec::new();
    for item in items {
        if let Err(error) = delete(&item) {
            errors.push(format!("{item}: {error}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_keys_attempts_every_item_and_preserves_refresh_tokens() {
        let mut attempts = Vec::new();
        let result = forget_keys(
            vec!["one".into(), "two".into()],
            vec!["three".into(), "four".into()],
            |item| {
                attempts.push(item.to_owned());
                match item {
                    "vault-key.one" => Err("denied".into()),
                    "server-key.three" => Err("busy".into()),
                    _ => Ok(()),
                }
            },
        );
        assert_eq!(
            attempts,
            [
                "vault-key.one",
                "vault-key.two",
                "server-key.three",
                "server-key.four"
            ]
        );
        assert_eq!(
            result,
            Err("vault-key.one: denied; server-key.three: busy".into())
        );
    }
}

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

    pub fn save(self, vault_id: &str, key: &[u8]) -> Result<(), String> {
        match self {
            Self::Off => Ok(()),
            Self::System => keyring::Entry::new(SERVICE, &account(vault_id))
                .and_then(|entry| entry.set_secret(key))
                .map_err(|e| e.to_string()),
        }
    }

    /// The saved key, or `None` when there isn't one.
    pub fn load(self, vault_id: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        match self {
            Self::Off => Ok(None),
            Self::System => match keyring::Entry::new(SERVICE, &account(vault_id))
                .and_then(|entry| entry.get_secret())
            {
                Ok(key) => Ok(Some(Zeroizing::new(key))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            },
        }
    }

    /// Forgets a vault's key; a key that isn't there is not an error.
    pub fn delete(vault_id: &str) -> Result<(), String> {
        match keyring::Entry::new(SERVICE, &account(vault_id))
            .and_then(|entry| entry.delete_credential())
        {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

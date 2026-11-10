//! This device's app settings, in `desktop-settings.json` beside `vaults.json`.

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "desktop-settings.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Keep each vault's key in the system keyring and unlock with it at launch.
    /// Off by default: the keyring opens with the login session, with no prompt of
    /// its own, so this trades a passphrase for anyone at the account getting in.
    pub remember_keys: bool,
}

impl Settings {
    /// The saved settings; defaults when there are none or they can't be read.
    pub fn load(root: &Path) -> Self {
        std::fs::read(root.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let tmp = root.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, root.join(FILE)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembering_keys_is_off_until_turned_on_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!Settings::load(dir.path()).remember_keys);
        Settings {
            remember_keys: true,
        }
        .save(dir.path())
        .unwrap();
        assert!(Settings::load(dir.path()).remember_keys);
    }

    #[test]
    fn an_unreadable_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
    }
}
